(function(){
'use strict';

/* ============ 1. 工具与 Tauri 桥接 ============ */
var $ = function(s, r){ return (r || document).querySelector(s); };
var $$ = function(s, r){ return Array.prototype.slice.call((r || document).querySelectorAll(s)); };
var esc = function(s){ return String(s == null ? '' : s).replace(/[&<>"']/g, function(c){ return {'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]; }); };
var escRe = function(s){ return s.replace(/[.*+?^$()|[\]{}\\]/g, '\\$&'); };

var SE = window.__TAURI__ || null;
var invoke = function(){
  if(!SE || !SE.core || !SE.core.invoke) return Promise.reject(new Error('Tauri 接口不可用'));
  return SE.core.invoke.apply(SE.core, arguments);
};
var listen = (SE && SE.event && SE.event.listen) ? SE.event.listen.bind(SE.event) : null;
var currentWindow = function(){ return (SE && SE.window && SE.window.getCurrentWindow) ? SE.window.getCurrentWindow() : null; };
function shortErr(e){
  if(!e) return '未知错误';
  if(typeof e === 'string') return e;
  if(e.message) return e.message;
  try { return JSON.stringify(e); } catch(_) { return String(e); }
}

/* ============ 2. 格式化 ============ */
var fmtNum = function(n){ return Number(n || 0).toLocaleString('zh-CN'); };
var pad2 = function(n){ return String(n).padStart(2, '0'); };
function absTime(ms){
  if(!ms) return '—';
  var d = new Date(ms);
  return d.getFullYear() + '-' + pad2(d.getMonth() + 1) + '-' + pad2(d.getDate()) + ' ' + pad2(d.getHours()) + ':' + pad2(d.getMinutes());
}
function hhmm(ms){ var d = new Date(ms); return pad2(d.getHours()) + ':' + pad2(d.getMinutes()); }
function hhmmss(ms){ var d = new Date(ms); return pad2(d.getHours()) + ':' + pad2(d.getMinutes()) + ':' + pad2(d.getSeconds()); }
function relTime(ms){
  if(!ms) return '—';
  var diff = Date.now() - ms;
  if(diff < 0) return absTime(ms);
  var m = Math.floor(diff / 60000);
  if(m < 1) return '刚刚';
  if(m < 60) return m + ' 分钟前';
  var h = Math.floor(m / 60);
  if(h < 24) return h + ' 小时前';
  var d = Math.floor(h / 24);
  if(d === 1) return '昨天';
  if(d < 30) return d + ' 天前';
  return absTime(ms).slice(0, 10);
}
function fmtBytes(n){
  n = Number(n || 0);
  if(n < 1024) return n + ' B';
  var kb = n / 1024;
  if(kb < 1024) return kb.toFixed(1) + ' KB';
  var mb = kb / 1024;
  if(mb < 1024) return mb.toFixed(1) + ' MB';
  return (mb / 1024).toFixed(2) + ' GB';
}
function splitBytes(n){
  var s = fmtBytes(n);
  var i = s.lastIndexOf(' ');
  return { num: s.slice(0, i), unit: s.slice(i + 1) };
}
function fmtDur(ms){
  ms = Number(ms || 0);
  if(ms < 1000) return Math.round(ms) + ' ms';
  return (ms / 1000).toFixed(1) + ' s';
}

/* ============ 3. 常量与状态 ============ */
var SHORT = { dsh:'dsh', codex:'codex', 'claude-code':'claude', opencode:'opencode', minimax:'minimax', pi:'pi', omp:'omp', zcode:'zcode', gemini:'gemini', qwen:'qwen', cline:'cline', roo:'roo', kilo:'kilo', aider:'aider', cursor:'cursor' };
var MODES = [['keyword','keyword'],['semantic','semantic'],['hybrid','hybrid']];
var RANGES = [['all','all'],['7','7d'],['30','30d']];
var THEMES = [['system','system'],['light','light'],['dark','dark']];

var state = {
  view: 'sources',
  theme: localStorage.getItem('scrollog-theme') || 'system',
  syncing: false,
  syncLabel: '正在同步…',
  syncingRows: {},
  syncProgress: null,
  tray: false,
  helpOpen: false,
  ddOpen: null,
  onboarding: false,
  onboardSel: {},
  onboardScan: null,
  onboardBusy: false,
  sourcesScan: null,
  connect: { loading: false, sources: null, mcp: null, error: null, confirmOff: null, busy: {} },
  connectSeq: 0,
  stats: null,
  config: null,
  semantic: null,
  semanticForm: null,
  semanticBusy: false,
  rebuilding: false,
  sources: [],
  projects: [],
  recents: [],
  srcUi: { open: null, missingOpen: (function(){ try { return localStorage.getItem('scrollog-missing-open') === '1'; } catch(_) { return false; } })(), recents: {}, seq: 0 },
  lastReport: null,
  log: [],
  logSeeded: false,
  search: { query: '', mode: 'keyword', sources: [], project: 'all', range: 'all', reading: null, detail: null, hits: [], loading: false, elapsed: null, note: null, modeUsed: null, error: null, errorReader: null, seq: 0, expanded: {}, sel: -1, preview: null, loaded: false, key: null, listScroll: 0, returnScroll: 0, readerReturn: null, readerToks: [], readerQuery: '', matchHits: [], matchPos: 0, matchScroll: false, turnActive: -1 }
};
var splitMq = window.matchMedia ? window.matchMedia('(min-width: 1200px)') : { matches: false };
function splitOn(){ return !!splitMq.matches; }
var previewCache = {};
var previewSeq = 0;
var previewTimer = null;

/* ============ 4. 主题 ============ */
var mq = window.matchMedia ? window.matchMedia('(prefers-color-scheme: dark)') : { matches: false };
function effectiveTheme(){ return state.theme === 'system' ? (mq.matches ? 'dark' : 'light') : state.theme; }
function applyTheme(){
  document.documentElement.dataset.theme = effectiveTheme();
  localStorage.setItem('scrollog-theme', state.theme);
  try { invoke('set_window_theme', { theme: effectiveTheme() }).then(syncWindowMaterial).catch(function(){}); } catch(e){}
}
function syncWindowMaterial(){
  try {
    invoke('window_material').then(function(m){
      document.documentElement.dataset.material = m === 'mica' ? 'mica' : 'solid';
    }).catch(function(){ document.documentElement.dataset.material = 'solid'; });
  } catch(e){ document.documentElement.dataset.material = 'solid'; }
}
function onSystemTheme(){
  if(state.theme !== 'system') return;
  applyTheme();
  renderChrome();
  if(state.view === 'settings' && !state.search.reading && !settingsBusy()) renderSettings();
}
if(mq.addEventListener) mq.addEventListener('change', onSystemTheme);
else if(mq.addListener) mq.addListener(onSystemTheme);

/* ============ 5. Toast ============ */
function toast(msg, kind){
  var el = document.createElement('div');
  el.className = 'toast' + (kind === 'warn' ? ' warn' : '');
  el.textContent = msg;
  $('#toasts').appendChild(el);
  setTimeout(function(){ el.remove(); }, kind === 'warn' ? 3600 : 2600);
}

/* ============ 6. 来源数据 ============ */
function buildSources(stats){
  return ((stats && stats.sources) || []).map(function(s){
    var status = !s.detected ? 'missing' : (s.experimental ? 'exp' : ((s.legacy_count || 0) > 0 ? 'warn' : 'ok'));
    var note = '';
    if((s.legacy_count || 0) > 0) note = s.legacy_count + ' 个旧格式会话需在原工具升级后才能读取';
    if(s.detected && (s.error_count || 0) > 0 && s.last_error){ note = (note ? note + ' · ' : '') + '同步提示：' + s.last_error; }
    return {
      id: s.source, name: s.label,
      short: SHORT[s.source] || String(s.label || s.source).slice(0, 2),
      path: s.root || '未探测到数据目录',
      status: status, exp: !!s.experimental,
      readable: !!s.detected || (s.session_count || 0) > 0,
      sessions: s.session_count || 0, messages: s.message_count || 0,
      errorCount: s.error_count || 0, legacy: s.legacy_count || 0,
      lastActiveAt: s.last_active_at || 0, lastSyncAt: s.last_sync_at || 0,
      active: relTime(s.last_active_at || 0), sync: relTime(s.last_sync_at || 0), note: note
    };
  });
}
function sourceInfo(id){
  for(var i = 0; i < state.sources.length; i++){ if(state.sources[i].id === id) return state.sources[i]; }
  return { id: id, name: id || '未知', short: SHORT[id] || String(id || 'ai').slice(0, 2), status: 'ok' };
}

/* ============ 7. 同步日志 ============ */
function appendLog(lines){
  if(!lines || !lines.length) return;
  for(var i = 0; i < lines.length; i++) state.log.push(lines[i]);
  if(state.log.length > 60) state.log = state.log.slice(-60);
  renderLog();
}
function pushLog(kind, text, meta){
  appendLog([{ t: hhmmss(Date.now()), kind: kind, text: text, meta: meta || '' }]);
}
function seedLog(){
  if(state.logSeeded) return;
  if(state.log.length){ state.logSeeded = true; return; }
  var st = state.stats;
  if(!st || !st.last_sync_at || !state.sources.length) return;
  state.logSeeded = true;
  var det = state.sources.filter(function(s){ return s.status !== 'missing'; });
  det.slice().sort(function(a, b){ return (a.lastSyncAt || 0) - (b.lastSyncAt || 0); }).forEach(function(s){
    state.log.push({ t: hhmmss(s.lastSyncAt || st.last_sync_at), kind: 'sync', text: s.short, meta: fmtNum(s.sessions) + ' sess' });
  });
  state.log.push({ t: hhmmss(st.last_sync_at), kind: 'done', text: det.length + ' sources', meta: fmtDur(st.last_sync_duration_ms) });
  renderLog();
}
function renderLog(){
  var box = $('#logLines');
  if(!box) return;
  if(!state.log.length){ box.innerHTML = '<div>no sync yet</div>'; return; }
  var lines = state.log.slice(-8);
  var html = state.log.length > lines.length ? '<div>…</div>' : '';
  html += lines.map(function(l){
    var cls = l.kind === 'done' ? 'ok' : l.kind === 'run' ? 'run' : l.kind === 'err' ? 'err' : 's';
    return '<div>' + esc(l.t) + ' <span class="' + cls + '">' + esc(l.kind) + '</span> ' + esc(l.text) + ' <span class="' + cls + '">' + esc(l.meta) + '</span></div>';
  }).join('');
  box.innerHTML = html;
}

/* ============ 8. 侧边栏 / 状态栏 ============ */
function renderNav(){
  var items = [['sources','来源','1'],['search','搜索','2'],['settings','设置','3'],['connect','连接','4']];
  var cur = state.search.reading ? 'search' : state.view;
  var nav = $('#nav');
  if(nav){
    nav.innerHTML = items.map(function(it){
      return '<button type="button" class="nav-item' + (cur === it[0] ? ' active' : '') + '" data-act="nav" data-view="' + it[0] + '"><span class="nav-ind">' + (cur === it[0] ? '>' : '') + '</span><span class="nav-key">' + it[2] + '</span><span>' + it[1] + '</span></button>';
    }).join('');
  }
  var tv = $('#tbView');
  if(tv) tv.textContent = state.search.reading ? 'search/' + state.search.reading : state.view;
}
function renderSideSync(){
  var b = $('#sideSync');
  if(!b) return;
  b.disabled = state.syncing;
  b.textContent = state.syncing ? '[ 同步中… ]' : '[ 立即同步 ]';
}
function renderStatus(){
  var sb = $('#statusbar');
  if(!sb) return;
  var st = state.stats;
  var reading = !!state.search.reading;
  var mode = state.syncing ? 'SYNC' : reading ? 'READ' : state.view === 'search' ? 'FIND' : state.view === 'settings' ? 'CONF' : state.view === 'connect' ? 'LINK' : 'NORMAL';
  var det = state.sources.filter(function(s){ return s.status !== 'missing'; }).length;
  var syncTxt, dotCls;
  if(state.syncing){ syncTxt = 'syncing…'; dotCls = 'sb-dot run'; }
  else if(st && st.last_sync_at){ syncTxt = 'synced ' + hhmm(st.last_sync_at); dotCls = 'sb-dot'; }
  else { syncTxt = 'not synced'; dotCls = 'sb-dot off'; }
  sb.innerHTML =
    '<span class="sb-mode">' + mode + '</span>' +
    '<span class="sb-seg"><i class="' + dotCls + '"></i>' + esc(syncTxt) + '</span>' +
    '<span class="sb-seg">' + (st ? fmtNum(st.total_sessions) : '—') + ' sessions</span>' +
    '<span class="sb-seg">' + (st ? fmtNum(st.total_messages) : '—') + ' msgs</span>' +
    '<span class="sb-seg">' + (st ? fmtBytes(st.db_size_bytes) : '—') + '</span>' +
    '<span class="sb-seg">' + det + ' sources</span>' +
    '<span class="sb-spacer"></span>' +
    '<span class="sb-seg">' + effectiveTheme() + '</span>' +
    '<span class="sb-seg">UTF-8</span>' +
    '<span class="sb-seg last">v' + esc(state.config ? state.config.version : '—') + '</span>';
}
function renderChrome(){
  renderNav();
  renderLog();
  renderSideSync();
  renderStatus();
  renderTray();
}

/* ============ 9. 视图切换 ============ */
var VIEW_IDS = { sources: '#viewSources', search: '#viewSearch', settings: '#viewSettings', connect: '#viewConnect', reader: '#viewReader' };
function currentVisible(){
  if(state.view === 'search' && state.search.reading) return 'reader';
  return state.view;
}
function applyVisibility(){
  var cur = currentVisible();
  Object.keys(VIEW_IDS).forEach(function(k){
    var el = $(VIEW_IDS[k]);
    if(el) el.hidden = (k !== cur);
  });
}
function settingsBusy(){
  var a = document.activeElement;
  return !!(a && a.closest && a.closest('#viewSettings') && a.matches && a.matches('input,select,textarea'));
}
function fetchSemanticStatus(){
  invoke('semantic_status').then(function(s){
    state.semantic = s;
    if(state.view === 'settings' && !state.search.reading && !settingsBusy()) renderSettings();
  }).catch(function(){});
}
function switchView(view, focusSearch){
  var st = state.search;
  var prev = state.view;
  state.view = view;
  state.ddOpen = null;
  if(view === 'search') st.reading = null;
  var main = $('#main');
  if(prev === 'search' && view !== 'search' && main) st.listScroll = main.scrollTop;
  renderChrome();
  applyVisibility();
  if(view === 'search'){
    var same = st.key === searchKey() && st.loaded;
    if(main) main.scrollTop = same ? (st.listScroll || 0) : 0;
    renderSearch();
    if(same){
      if(st.hits.length && st.sel >= 0) selectHit(st.sel, false);
    } else {
      runSearch();
    }
    if(focusSearch){ var q = $('#q'); if(q) q.focus(); }
  } else {
    if(main) main.scrollTop = 0;
    if(view === 'settings'){
      if(!state.semanticForm && state.config) state.semanticForm = Object.assign({}, state.config.semantic);
      renderSettings();
      fetchSemanticStatus();
    } else if(view === 'sources'){
      renderSources();
    } else if(view === 'connect'){
      renderConnect();
      loadConnectData();
    }
  }
  syncScrollEdge();
}

/* ============ 10. 来源视图 ============ */
function statusText(s){
  if(s.status === 'missing') return '<span class="st off">○ 未安装</span>' + (s.exp ? ' <span class="st info">◆ 实验性</span>' : '');
  if(s.status === 'warn') return '<span class="st ok">● 可读</span> <span class="st warn">▲ 需升级</span>';
  if(s.status === 'exp') return '<span class="st info">◆ 实验性</span>';
  return '<span class="st ok">● 可读</span>';
}
function srcRow(s){
  var muted = s.status === 'missing' && !s.sessions;
  var rowSync = !!state.syncingRows[s.id];
  var clickable = !muted && s.readable;
  var open = clickable && state.srcUi.open === s.id;
  var act = '';
  if(s.readable){
    act = '<button type="button" data-act="sync-row" data-id="' + esc(s.id) + '"' + (rowSync || state.syncing ? ' disabled' : '') + '>' + (rowSync ? '[同步中]' : '[同步]') + '</button>';
  }
  return '<div class="trow' + (muted ? ' muted' : '') + (open ? ' open' : '') + (clickable ? ' clickable' : '') + '"' +
      (clickable ? ' role="button" tabindex="0" data-act="src-row" data-id="' + esc(s.id) + '" aria-expanded="' + open + '"' : '') + '>' +
    '<div class="t-name">' + (clickable ? '<span class="t-caret">' + (open ? '▾' : '▸') + '</span>' : '') + esc(s.name) + '</div>' +
    '<div class="t-path" title="' + esc(muted ? '' : s.path) + '">' + esc(muted ? '—' : s.path) + '</div>' +
    '<div class="t-num">' + (muted ? '·' : fmtNum(s.sessions)) + '</div>' +
    '<div class="t-cell">' + (muted ? '·' : (s.lastActiveAt ? esc(s.active) : '—')) + '</div>' +
    '<div class="t-cell">' + (muted ? '·' : (s.lastSyncAt ? esc(s.sync) : '从未')) + '</div>' +
    '<div class="t-status">' + statusText(s) + '</div>' +
    '<div class="t-act">' + act + '</div>' +
    (s.note ? '<div class="t-note">↳ ' + esc(s.note) + '</div>' : '') +
  '</div>' + (open ? srcDetailHtml(s) : '');
}
function srcDetailHtml(s){
  var rec = state.srcUi.recents[s.id];
  var list;
  if(!rec || rec.loading) list = '<div class="sd-empty"><span class="spin">|</span> loading…</div>';
  else if(rec.error) list = '<div class="sd-empty err">最近会话读取失败：' + esc(rec.error) + '</div>';
  else if(!rec.items || !rec.items.length) list = '<div class="sd-empty">该来源还没有已归档的会话</div>';
  else list = rec.items.map(function(h){
    return '<button type="button" class="sd-item" data-act="open" data-id="' + h.session_id + '">' +
      '<span class="sd-ln">' + h.session_id + '</span>' +
      '<span class="sd-main"><span class="sd-title" title="' + esc(h.title || '') + '">' + esc(h.title || '未命名会话') + '</span>' +
      '<span class="sd-meta"><span>' + esc(relTime(h.updated_at)) + '</span><span>' + fmtNum(h.message_count) + ' msgs</span>' +
      (h.project ? '<span class="sd-proj" title="' + esc(h.project) + '">' + esc(h.project) + '</span>' : '') + '</span>' +
      (h.snippet ? '<span class="sd-snip">' + h.snippet + '</span>' : '') + '</span></button>';
  }).join('');
  var rowSync = !!state.syncingRows[s.id];
  return '<div class="src-detail" data-src="' + esc(s.id) + '">' +
    '<div class="sd-grid">' +
      '<span class="sd-k">path</span><span class="sd-v" title="' + esc(s.path) + '">' + esc(s.path) + '</span>' +
      '<span class="sd-k">last sync</span><span class="sd-v">' + (s.lastSyncAt ? esc(absTime(s.lastSyncAt)) + ' · ' + esc(s.sync) : '从未同步') + '</span>' +
      '<span class="sd-k">last active</span><span class="sd-v">' + (s.lastActiveAt ? esc(absTime(s.lastActiveAt)) + ' · ' + esc(s.active) : '—') + '</span>' +
      '<span class="sd-k">archived</span><span class="sd-v">' + fmtNum(s.sessions) + ' 会话 · ' + fmtNum(s.messages) + ' 消息' + (s.legacy ? ' · ' + fmtNum(s.legacy) + ' 旧格式' : '') + (s.errorCount ? ' · ' + fmtNum(s.errorCount) + ' 问题' : '') + '</span>' +
      (s.note ? '<span class="sd-k">note</span><span class="sd-v warn">' + esc(s.note) + '</span>' : '') +
    '</div>' +
    '<div class="sd-actions">' +
      '<button type="button" class="btn" data-act="sync-row" data-id="' + esc(s.id) + '"' + (rowSync || state.syncing ? ' disabled' : '') + '>' + (rowSync ? '[同步中…]' : '[ 同步此来源 ]') + '</button>' +
      '<button type="button" class="btn ghost" data-act="open-src-dir" data-id="' + esc(s.id) + '">[ 打开目录 ]</button>' +
      '<span class="sd-hint">最近 5 个会话 · 点击进入阅读器</span>' +
    '</div>' +
    '<div class="sd-list">' + list + '</div>' +
  '</div>';
}
function loadSrcRecent(id, force){
  var ui = state.srcUi;
  var cur = ui.recents[id];
  if(cur && !force && (cur.loading || cur.items || cur.error)) return;
  var rec = { loading: true, items: null, error: null, token: ++ui.seq };
  ui.recents[id] = rec;
  invoke('recent_sessions', { limit: 5, source: id }).then(function(items){
    if(ui.recents[id] !== rec) return;
    ui.recents[id] = { loading: false, items: items || [], error: null, token: rec.token };
    if(ui.open === id && state.view === 'sources' && !state.search.reading) renderSources();
  }).catch(function(e){
    if(ui.recents[id] !== rec) return;
    ui.recents[id] = { loading: false, items: null, error: shortErr(e), token: rec.token };
    if(ui.open === id && state.view === 'sources' && !state.search.reading) renderSources();
  });
}
function toggleSrcRow(id){
  var ui = state.srcUi;
  if(ui.open === id){ ui.open = null; renderSources(); return; }
  ui.open = id;
  renderSources();
  var rec = ui.recents[id];
  if(!rec || rec.error) loadSrcRecent(id, true);
}
function syncReadHtml(){
  var st = state.stats;
  if(state.syncing){
    var sp = state.syncProgress;
    var line = 'syncing…';
    if(sp && sp.done){
      line = 'syncing ' + sp.done + (sp.total ? ' / ' + sp.total : '') + ' · ' + esc(sp.last) + (sp.errors ? ' !' + sp.errors : '') + (sp.added ? ' +' + fmtNum(sp.added) : '') + (sp.updated ? ' ~' + fmtNum(sp.updated) : '');
    }
    return '<div class="sync-read run" id="syncRead"><span class="st run">●</span><span class="sr-k">SYNC</span><span class="sr-line">' + line + '</span></div>';
  }
  var syncingIds = Object.keys(state.syncingRows || {}).filter(function(k){ return !!state.syncingRows[k]; });
  if(syncingIds.length){
    return '<div class="sync-read run" id="syncRead"><span class="st run">●</span><span class="sr-k">SYNC</span><span class="sr-line">syncing ' + esc(SHORT[syncingIds[0]] || syncingIds[0]) + '…</span></div>';
  }
  if(!st || !st.last_sync_at){
    return '<div class="sync-read" id="syncRead"><span class="st off">○</span><span class="sr-k">LAST SYNC</span><span class="sr-line">尚未同步</span></div>';
  }
  var sep = '<span class="sep">·</span>';
  var parts = ['<b title="' + esc(absTime(st.last_sync_at)) + '">' + esc(relTime(st.last_sync_at)) + '</b>', esc(hhmmss(st.last_sync_at))];
  var rep = state.lastReport;
  if(rep){
    parts.push('+' + fmtNum(rep.added || 0) + ' 新增');
    parts.push('~' + fmtNum(rep.updated || 0) + ' 更新');
    if(rep.removed) parts.push('-' + fmtNum(rep.removed) + ' 移除');
    if(rep.errors) parts.push('!' + fmtNum(rep.errors) + ' 问题');
  }
  if(st.last_sync_duration_ms) parts.push(esc(fmtDur(st.last_sync_duration_ms)));
  var iv = state.config ? state.config.syncIntervalMinutes : 0;
  parts.push(iv > 0 ? '每 ' + iv + ' 分钟自动' : '自动同步关闭');
  return '<div class="sync-read" id="syncRead"><span class="st ok">●</span><span class="sr-k">LAST SYNC</span><span class="sr-line">' + parts.join(sep) + '</span></div>';
}
function recentPanelHtml(){
  var list = (state.recents || []).slice(0, 6);
  if(!list.length) return '';
  var items = list.map(function(h){
    var si = sourceInfo(h.source);
    return '<button type="button" class="ra-item" data-act="open" data-id="' + h.session_id + '">' +
      '<span class="ra-ln">' + h.session_id + '</span>' +
      '<span class="ra-main"><span class="ra-title" title="' + esc(h.title || '') + '">' + esc(h.title || '未命名会话') + '</span>' +
      '<span class="ra-sub"><span class="ra-src">' + esc(si.short) + '</span><span class="ra-time" title="' + esc(absTime(h.updated_at)) + '">' + esc(relTime(h.updated_at)) + '</span><span class="ra-snip">' + (h.snippet || '') + '</span></span></span></button>';
  }).join('');
  return '<div class="panel ra-panel"><div class="panel-title"><span>RECENTLY ARCHIVED · ' + list.length + '</span><button type="button" class="panel-link" data-act="recent-all">[ 在搜索中查看全部 ]</button></div><div class="ra-grid">' + items + '</div></div>';
}
function cell(k, v, u){ return '<div class="cellx"><div class="k">' + k + '</div><div class="v">' + v + (u ? '<span class="u">' + u + '</span>' : '') + '</div></div>'; }
function renderSources(){
  var box = $('#viewSources');
  if(!box) return;
  var st = state.stats;
  var head = '<div class="view-head"><div><h1 class="view-title">sources</h1><p class="view-sub">自动发现本机 Agent 会话，增量同步到本地记忆库</p></div>';
  if(!st){
    box.innerHTML = head + '</div><div class="empty"><div class="big"><span class="spin">|</span> loading…</div><div>正在读取来源与归档状态</div></div>';
    return;
  }
  var srcs = state.sources;
  var det = srcs.filter(function(s){ return s.status !== 'missing'; });
  var max = 1;
  det.forEach(function(s){ if(s.sessions > max) max = s.sessions; });
  var bars = det.length ? det.map(function(s){
    var n = Math.max(1, Math.round(s.sessions / max * 30));
    var bar = '';
    for(var i = 0; i < n; i++) bar += '█';
    return '<div class="bar-row"><span class="bar-name" title="' + esc(s.name) + '">' + esc(s.short) + '</span><span class="bar-fill">' + bar + '</span><span class="bar-num">' + fmtNum(s.sessions) + '</span></div>';
  }).join('') : '<div class="empty"><div>' + (srcs.length ? '未探测到本机 Agent 数据目录' : '未启用任何 Agent 来源') + '</div></div>';
  var groups = [
    { key: 'read', title: 'READABLE', items: srcs.filter(function(s){ return s.status === 'ok'; }) },
    { key: 'attention', title: 'NEEDS UPGRADE / EXPERIMENTAL', items: srcs.filter(function(s){ return s.status === 'warn' || s.status === 'exp'; }) },
    { key: 'missing', title: 'NOT INSTALLED', items: srcs.filter(function(s){ return s.status === 'missing'; }) }
  ].filter(function(g){ return g.items.length; });
  var groupHtml = groups.map(function(g){
    if(g.key === 'missing'){
      var mo = !!state.srcUi.missingOpen;
      return '<button type="button" class="tgroup tgroup-btn" data-act="toggle-missing" aria-expanded="' + mo + '"><span class="tg-caret">' + (mo ? '▾' : '▸') + '</span><span>' + g.title + ' · ' + g.items.length + '</span><span class="tg-hint">' + (mo ? '点击收起' : '本机未探测到 · 点击展开') + '</span></button>' +
        (mo ? g.items.map(srcRow).join('') : '');
    }
    return '<div class="tgroup">' + g.title + ' · ' + g.items.length + '</div>' + g.items.map(srcRow).join('');
  }).join('');
  var db = splitBytes(st.db_size_bytes);
  box.innerHTML = head +
      '<button type="button" class="btn primary" data-act="sync"' + (state.syncing ? ' disabled' : '') + '>' + (state.syncing ? '[ 同步中… ]' : '[ 全部同步 ]') + '</button></div>' +
    syncReadHtml() +
    '<div class="overview">' +
      '<div class="strip">' + cell('SESSIONS', fmtNum(st.total_sessions), '个') + cell('MESSAGES', fmtNum(st.total_messages), '条') + cell('SOURCES', det.length + ' / ' + srcs.length, '') + cell('DB SIZE', esc(db.num), esc(db.unit)) + '</div>' +
      '<div class="panel"><div class="panel-title">SESSIONS BY SOURCE</div><div class="bars">' + bars + '</div></div>' +
    '</div>' +
    recentPanelHtml() +
    '<div class="panel">' +
      '<div class="thead"><div>SOURCE</div><div>PATH</div><div>SESS</div><div>ACTIVE</div><div>SYNC</div><div>STATUS</div><div></div></div>' +
      (groups.length ? groupHtml : ((state.config && Array.isArray(state.config.selectedSources) && state.config.selectedSources.length === 0) ? '<div class="empty"><div class="big">未启用任何 Agent</div><div>在「连接」页勾选要读取的 Agent 后会自动拉取历史</div><button type="button" class="btn" data-act="nav" data-view="connect">[ 打开连接页 ]</button></div>' : '<div class="empty"><div class="big">no sources</div><div>未发现任何 Agent 来源</div></div>')) +
    '</div>';
}

/* ============ 11. 搜索 ============ */
function tokens(q){ return String(q || '').toLowerCase().split(/[\s,，、]+/).filter(Boolean); }
function hl(text, toks){
  text = String(text == null ? '' : text);
  if(!toks.length) return esc(text);
  var re = new RegExp('(' + toks.map(escRe).join('|') + ')', 'ig');
  return text.split(re).map(function(p, i){ return i % 2 ? '<mark>' + esc(p) + '</mark>' : esc(p); }).join('');
}
function hasSrc(id){ return state.search.sources.indexOf(id) >= 0; }
function segHtml(name, opts, value){
  return '<div class="seg" data-seg="' + name + '" role="group">' +
    opts.map(function(o){ return '<button type="button" data-act="seg" data-seg="' + name + '" data-value="' + o[0] + '" aria-pressed="' + (o[0] === String(value)) + '">' + o[1] + '</button>'; }).join('') + '</div>';
}
function renderSrcDD(){
  var panel = $('#srcPanel');
  if(!panel) return;
  var items = state.sources.filter(function(s){ return s.status !== 'missing' || s.sessions > 0; });
  panel.innerHTML = '<div class="dd-head"><span>SOURCE</span><span><button type="button" data-act="src-all">all</button><button type="button" data-act="src-clear">none</button></span></div>' +
    (items.length ? items.map(function(s){
      return '<div class="check-row" role="checkbox" tabindex="0" aria-checked="' + hasSrc(s.id) + '" data-act="src-toggle" data-id="' + esc(s.id) + '"><span class="check-box">x</span><span class="lbl" title="' + esc(s.name) + '">' + esc(s.short) + '</span><span class="check-count">' + fmtNum(s.sessions) + '</span></div>';
    }).join('') : '<div class="check-row"><span class="lbl">无可用来源</span></div>');
  var chip = $('#srcDd') ? $('#srcDd').querySelector('.chip') : null;
  if(chip){
    var n = state.search.sources.length;
    chip.classList.toggle('has-value', n > 0);
    var v = chip.querySelector('.val');
    if(v) v.textContent = n ? '已选 ' + n + ' 项' : 'all';
  }
}
function renderProjDD(){
  var panel = $('#projPanel');
  if(!panel) return;
  var list = state.projects || [];
  var cur = state.search.project;
  panel.innerHTML = '<div class="dd-head"><span>PROJECT</span><span><button type="button" data-act="proj-clear">all</button></span></div>' +
    '<div class="check-row" role="radio" tabindex="0" aria-checked="' + (cur === 'all') + '" data-act="proj-pick" data-value="all"><span class="check-box">x</span><span class="lbl">all</span></div>' +
    (list.length ? list.map(function(p){
      return '<div class="check-row" role="radio" tabindex="0" aria-checked="' + (cur === p.project) + '" data-act="proj-pick" data-value="' + esc(p.project) + '" title="' + esc(p.project) + '"><span class="check-box">x</span><span class="lbl">' + esc(p.project) + '</span><span class="check-count">' + fmtNum(p.session_count) + '</span></div>';
    }).join('') : '<div class="check-row"><span class="lbl">归档里没有记录项目路径</span></div>');
  var chip = $('#projDd') ? $('#projDd').querySelector('.chip') : null;
  if(chip){
    chip.classList.toggle('has-value', cur !== 'all');
    var v = chip.querySelector('.val');
    if(v){ v.textContent = cur === 'all' ? 'all' : cur; v.title = cur === 'all' ? '' : cur; }
  }
}
function syncDdClasses(){
  var s = $('#srcDd'), p = $('#projDd');
  if(s) s.classList.toggle('open', state.ddOpen === 'src');
  if(p) p.classList.toggle('open', state.ddOpen === 'proj');
}
function noticeHtml(msg, kind){
  var cls = kind === 'err' ? 'err' : kind === 'info' ? 'info' : 'warn';
  var sym = kind === 'err' ? '✗' : kind === 'info' ? '●' : '▲';
  return '<div class="hintrow"><span class="st ' + cls + '">' + sym + '</span><span>' + esc(msg) + '</span></div>';
}
function hitTag(h){
  if(h.match_kind === 'semantic') return '<span class="hit-tag">--semantic ' + (Number(h.score) || 0).toFixed(2) + '</span>';
  if(h.match_kind === 'hybrid') return '<span class="hit-tag">--hybrid rrf ' + (Number(h.score) || 0).toFixed(3) + '</span>';
  return '';
}
function hitHtml(h, toks, idx, sel){
  var si = sourceInfo(h.source);
  return '<button type="button" class="hit' + (sel ? ' sel' : '') + '" data-act="open" data-id="' + h.session_id + '" data-idx="' + idx + '"' + (sel ? ' aria-current="true"' : '') + '><span class="hit-ln">' + h.session_id + '</span><span class="hit-main">' +
    '<span class="hit-title" title="' + esc(h.title || '') + '">' + hl(h.title, toks) + '</span>' +
    '<span class="hit-meta"><span class="hit-src">' + esc(si.short) + '</span><span class="hit-time" title="' + esc(absTime(h.updated_at)) + '">' + esc(relTime(h.updated_at)) + '</span><span class="hit-n">' + fmtNum(h.message_count) + ' msgs</span></span>' +
    '<span class="hit-path" title="' + esc(h.project || '') + '">' + esc(h.project || '未记录项目路径') + '</span>' +
    '<span class="hit-snip">' + (h.snippet || '') + '</span>' + hitTag(h) + '</span></button>';
}
function emptyHtml(big, sub, showReset){
  return '<div class="empty"><div class="big">' + big + '</div><div>' + sub + '</div>' + (showReset ? '<button type="button" class="sugg" data-act="reset-filters">[ reset filters ]</button>' : '') + '</div>';
}
function hitsHtml(hits, toks, sel){
  return '<div class="hits">' + hits.map(function(h, i){ return hitHtml(h, toks, i, i === sel); }).join('') + '</div>';
}
function splitHtml(listInner){
  return '<div class="search-split"><div class="search-list">' + listInner + '</div><aside class="search-preview" id="searchPreview" aria-label="结果预览">' + previewInnerHtml() + '</aside></div>';
}
function searchBodyHtml(){
  var st = state.search;
  var hasFilter = st.sources.length > 0 || st.project !== 'all' || st.range !== 'all';
  var notes = (st.note ? noticeHtml(st.note, st.modeUsed === 'keyword' ? 'info' : 'warn') : '') + (st.error ? noticeHtml(st.error, 'err') : '');
  if(!st.query.trim()){
    var total = state.stats ? fmtNum(state.stats.total_sessions) : '—';
    var hint = '<div class="hintrow"><span>try:</span>' + ['报错','同步','测试','配置'].map(function(c){ return '<button type="button" class="sugg" data-act="sugg" data-q="' + c + '">' + c + '</button>'; }).join('') + '</div>';
    var body;
    if(st.loading && !st.hits.length) body = '<div class="empty"><div class="big"><span class="spin">|</span> loading…</div></div>';
    else if(st.hits.length) body = hitsHtml(st.hits, [], st.sel);
    else if(state.stats) body = emptyHtml('no sessions', '归档里还没有会话，先到 sources 页同步，或放宽筛选条件', hasFilter);
    else body = '<div class="empty"><div class="big"><span class="spin">|</span> loading…</div></div>';
    var list = '<div class="panel"><div class="grep-head">recent sessions · <b>' + total + '</b> total' + (st.loading && st.hits.length ? ' · refreshing…' : '') + '</div>' + body + '</div>';
    return hint + notes + splitHtml(list);
  }
  var toks = tokens(st.query);
  var modeTag = st.modeUsed === 'semantic' ? ' · --semantic' : st.modeUsed === 'hybrid' ? ' · --hybrid' : '';
  var content;
  if(st.loading && !st.hits.length) content = '<div class="empty"><div class="big"><span class="spin">|</span> searching…</div></div>';
  else if(st.hits.length) content = hitsHtml(st.hits, toks, st.sel);
  else {
    var kw = st.mode === 'keyword' || st.modeUsed === 'keyword';
    content = emptyHtml('no matches', kw ? '换个关键词，或放宽 --source / --project / --since' : '换个说法，或把 --since 放宽到 all', hasFilter);
  }
  var meta = '<b>' + fmtNum(st.hits.length) + '</b> matches' + (st.elapsed != null ? ' · ' + st.elapsed + ' ms' : '') + modeTag;
  var list2 = '<div class="panel"><div class="grep-head">' + meta + '</div>' + content + '</div>';
  return notes + splitHtml(list2);
}
function renderSearchBody(){
  var body = $('#searchBody');
  if(!body) return;
  body.innerHTML = searchBodyHtml();
  var c = $('#clearQ');
  if(c) c.hidden = !state.search.query;
}
function searchKey(){
  var st = state.search;
  return [st.query.trim(), st.mode, st.sources.join(','), st.project, st.range].join('\u0001');
}
function previewInnerHtml(){
  var st = state.search;
  var h = (st.sel >= 0 && st.hits[st.sel]) ? st.hits[st.sel] : null;
  if(!h) return '<div class="pv-empty">↑ ↓ 选择一条结果查看预览<br>⏎ 打开阅读器 · ? 快捷键</div>';
  var si = sourceInfo(h.source);
  var html = '<div class="pv-head"><span>PREVIEW</span><span>#' + h.session_id + ' · ' + esc(si.short) + '</span></div>' +
    '<div class="pv-title">' + esc(h.title || '未命名会话') + '</div>' +
    '<div class="pv-meta"><span>' + esc(relTime(h.updated_at)) + '</span><span>' + fmtNum(h.message_count) + ' msgs</span></div>' +
    (h.project ? '<div class="pv-path" title="' + esc(h.project) + '">' + esc(h.project) + '</div>' : '');
  html += '<div class="pv-scroll">';
  if(h.snippet) html += '<div class="pv-sec"><div class="pv-sec-h">命中上下文</div><div class="pv-snip">' + h.snippet + '</div></div>';
  html += '<div class="pv-sec"><div class="pv-sec-h">最近 3 轮</div>';
  var pv = st.preview;
  if(!pv || pv.id !== h.session_id || pv.loading){
    html += '<div class="pv-loading"><span class="spin">|</span> loading…</div>';
  } else if(pv.error){
    html += noticeHtml('预览加载失败：' + esc(pv.error), 'err');
  } else if(pv.data && pv.data.messages && pv.data.messages.length){
    html += pv.data.messages.map(function(m){
      var role = m.role === 'user' ? 'user' : m.role === 'summary' ? 'summ' : 'asst';
      return '<div class="pv-msg"><span class="pv-role ' + role + '">[' + role + ']</span><span class="pv-text">' + esc(m.text || '') + (m.truncated ? '…' : '') + '</span></div>';
    }).join('');
  } else {
    html += '<div class="pv-empty">该会话没有可预览的消息</div>';
  }
  html += '</div></div><div class="pv-foot"><button type="button" class="btn primary" data-act="open" data-id="' + h.session_id + '">[ ⏎ 打开会话 ]</button><span class="pv-hint">↑↓ 切换 · 单击选中，双击或 ⏎ 打开</span></div>';
  return html;
}
function renderPreview(){
  var el = $('#searchPreview');
  if(el) el.innerHTML = previewInnerHtml();
}
function fetchPreview(id){
  var st = state.search;
  if(previewCache[id]){
    if(st.preview && st.preview.id === id){ st.preview = { id: id, loading: false, error: null, data: previewCache[id] }; renderPreview(); }
    return;
  }
  var seq = ++previewSeq;
  invoke('session_preview', { id: id, turns: 3, chars: 180 }).then(function(p){
    if(seq !== previewSeq) return;
    if(p){
      if(Object.keys(previewCache).length > 120) previewCache = {};
      previewCache[id] = p;
    }
    if(st.preview && st.preview.id === id){
      st.preview.loading = false;
      st.preview.data = p;
      if(!p) st.preview.error = '会话不存在';
      renderPreview();
    }
  }).catch(function(e){
    if(seq !== previewSeq) return;
    if(st.preview && st.preview.id === id){ st.preview.loading = false; st.preview.error = shortErr(e); renderPreview(); }
  });
}
function selectHit(idx, scroll){
  var st = state.search;
  if(!st.hits.length){ st.sel = -1; return; }
  idx = Math.max(0, Math.min(st.hits.length - 1, idx));
  st.sel = idx;
  var rows = document.querySelectorAll('#searchBody .hit');
  for(var i = 0; i < rows.length; i++){
    rows[i].classList.toggle('sel', i === idx);
    if(i === idx){
      rows[i].setAttribute('aria-current', 'true');
      if(scroll && rows[i].scrollIntoView) rows[i].scrollIntoView({ block: 'nearest' });
    } else {
      rows[i].removeAttribute('aria-current');
    }
  }
  var h = st.hits[idx];
  clearTimeout(previewTimer);
  if(previewCache[h.session_id]){
    st.preview = { id: h.session_id, loading: false, error: null, data: previewCache[h.session_id] };
    renderPreview();
  } else {
    st.preview = { id: h.session_id, loading: true, error: null, data: null };
    renderPreview();
    previewTimer = setTimeout(function(){ fetchPreview(h.session_id); }, 70);
  }
}
function moveSel(delta){
  var st = state.search;
  if(state.view !== 'search' || st.reading || !st.hits.length) return;
  var next = st.sel < 0 ? (delta > 0 ? 0 : st.hits.length - 1) : st.sel + delta;
  selectHit(next, true);
}
function openSelected(){
  var st = state.search;
  var h = (st.sel >= 0 && st.hits[st.sel]) ? st.hits[st.sel] : null;
  if(h) openSession(h.session_id, { match: true });
}
function renderSearch(){
  var box = $('#viewSearch');
  if(!box) return;
  var st = state.search;
  box.innerHTML =
    '<div class="view-head"><div><h1 class="view-title">search</h1><p class="view-sub">跨来源检索所有 agent 的历史对话，全部在本机完成</p></div></div>' +
    '<div class="palette"><span class="prompt">&gt;</span>' +
      '<input id="q" type="text" placeholder="搜索所有 agent 的历史对话…" value="' + esc(st.query) + '" autocomplete="off" spellcheck="false" aria-label="搜索所有 agent 的历史对话">' +
      '<button type="button" class="tb-btn" data-act="clear-q" id="clearQ"' + (st.query ? '' : ' hidden') + '>clear</button><span class="kbd">/</span></div>' +
    '<div class="flags"><span class="fl">--mode</span>' + segHtml('mode', MODES, st.mode) +
      '<span class="fl">--source</span>' +
      '<div class="dd' + (state.ddOpen === 'src' ? ' open' : '') + '" id="srcDd"><button type="button" class="chip" data-act="dd" data-dd="src"><span class="val">all</span> ▾</button>' +
        '<div class="dd-panel list" id="srcPanel"></div></div>' +
      '<span class="fl">--project</span>' +
      '<div class="dd' + (state.ddOpen === 'proj' ? ' open' : '') + '" id="projDd"><button type="button" class="chip" data-act="dd" data-dd="proj"><span class="val">all</span> ▾</button>' +
        '<div class="dd-panel wide list" id="projPanel"></div></div>' +
      '<span class="fl">--since</span>' + segHtml('range', RANGES, st.range) +
    '</div><div id="searchBody"></div>';
  renderSrcDD();
  renderProjDD();
  renderSearchBody();
}
function runSearch(){
  var st = state.search;
  var seq = ++st.seq;
  var q = st.query.trim();
  var query = {
    q: q,
    sources: st.sources.length ? st.sources.slice() : null,
    project: st.project !== 'all' ? st.project : null,
    from_ms: st.range !== 'all' ? Date.now() - Number(st.range) * 86400000 : null,
    limit: 80,
    sort: 'relevance',
    include_archived: false,
    include_missing: false
  };
  st.key = searchKey();
  st.loaded = false;
  st.loading = true;
  st.error = null;
  if(q){ st.hits = []; st.sel = -1; st.preview = null; }
  clearTimeout(previewTimer);
  if(state.view === 'search' && !st.reading) renderSearchBody();
  var t0 = performance.now();
  invoke('search_sessions', { query: query, mode: st.mode }).then(function(outcome){
    if(seq !== st.seq) return;
    st.hits = outcome.hits || [];
    st.modeUsed = outcome.mode_used || 'keyword';
    st.note = outcome.note || null;
    st.elapsed = Math.round(performance.now() - t0);
    st.loading = false;
    st.loaded = true;
    st.sel = st.hits.length ? 0 : -1;
    st.preview = null;
    if(state.view === 'search' && !st.reading){
      renderSearchBody();
      if(st.sel >= 0) selectHit(0, false);
    }
  }).catch(function(e){
    if(seq !== st.seq) return;
    st.hits = []; st.sel = -1; st.preview = null;
    st.elapsed = null; st.note = null; st.modeUsed = null;
    st.loading = false; st.loaded = true;
    st.error = '检索失败：' + shortErr(e);
    if(state.view === 'search' && !st.reading) renderSearchBody();
  });
}
function setQuery(q, focus){
  var st = state.search;
  st.query = q;
  var inp = $('#q');
  if(inp) inp.value = q;
  var c = $('#clearQ');
  if(c) c.hidden = !q;
  if(st.reading) backToSearch(false);
  runSearch();
  if(focus){ var inp2 = $('#q'); if(inp2) inp2.focus(); }
}

/* ============ 12. 阅读器 ============ */
function textHtml(t, toks){
  t = String(t == null ? '' : t);
  var useToks = toks && toks.length;
  return t.split('\n\n').map(function(p){
    if(!useToks) return '<p>' + esc(p).replace(/\x60([^\x60]+)\x60/g, '<code class="inline">$1</code>').replace(/\n/g, '<br>') + '</p>';
    var out = '', last = 0, m;
    var re = /\x60([^\x60]+)\x60/g;
    while((m = re.exec(p))){
      if(m.index > last) out += hl(p.slice(last, m.index), toks).replace(/\n/g, '<br>');
      out += '<code class="inline">' + hl(m[1], toks).replace(/\n/g, '<br>') + '</code>';
      last = re.lastIndex;
    }
    if(last < p.length) out += hl(p.slice(last), toks).replace(/\n/g, '<br>');
    return '<p>' + out + '</p>';
  }).join('');
}
function detailToText(d){
  return d.messages.map(function(m){
    var who = m.role === 'user' ? '用户' : m.role === 'summary' ? '摘要' : '助手';
    return '[' + who + ']\n' + m.text;
  }).join('\n\n---\n\n');
}
function turnModel(msgs){
  var turns = [];
  (msgs || []).forEach(function(m, i){
    if(m.role !== 'user') return;
    var clean = String(m.text || '').replace(/\s+/g, ' ').trim();
    turns.push({ idx: i, no: turns.length + 1, label: clean || '(空消息)' });
  });
  return turns;
}
function turnListHtml(turns){
  return turns.map(function(t){
    var txt = t.label.slice(0, 120);
    return '<button type="button" class="turn-link" data-act="turn" data-idx="' + t.idx + '" title="' + esc(t.label.slice(0, 400)) + '"><span class="turn-no">' + pad2(t.no) + '</span><span class="turn-txt">' + esc(txt) + (t.label.length > 120 ? '…' : '') + '</span></button>';
  }).join('');
}
function matchHitsFor(msgs, toks){
  var out = [];
  if(!toks || !toks.length) return out;
  var re;
  try { re = new RegExp(toks.map(escRe).join('|'), 'gi'); } catch(_) { return out; }
  for(var i = 0; i < msgs.length; i++){
    var mm = String(msgs[i].text == null ? '' : msgs[i].text).match(re);
    if(mm && mm.length) out.push({ idx: i, count: mm.length });
  }
  return out;
}
function msgEl(idx){ return document.getElementById('msg-' + idx); }
function readerHeadH(){
  var h = document.querySelector('#viewReader .r-head') || document.querySelector('#viewReader .r-status');
  return h ? h.getBoundingClientRect().height : 0;
}
function scrollReaderToIdx(idx){
  var main = $('#main'), el = msgEl(idx);
  if(!main || !el) return;
  var delta = el.getBoundingClientRect().top - main.getBoundingClientRect().top - (readerHeadH() + 14);
  main.scrollTop = Math.max(0, main.scrollTop + delta);
}
function scrollReaderToMatch(idx){
  var main = $('#main'), el = msgEl(idx);
  if(!main || !el) return;
  var head = readerHeadH();
  var mainTop = main.getBoundingClientRect().top;
  var msgDelta = el.getBoundingClientRect().top - mainTop - (head + 14);
  var target = main.scrollTop + msgDelta;
  var mark = el.querySelector('.m-body mark');
  if(mark){
    var markDelta = mark.getBoundingClientRect().top - mainTop - (head + 90);
    if(main.scrollTop + markDelta > target) target = main.scrollTop + markDelta;
  }
  main.scrollTop = Math.max(0, target);
}
function syncTurnSpy(){
  var st = state.search;
  if(state.view !== 'search' || !st.reading || !st.detail) return;
  var anchors = $$('#viewReader .m[data-turn]');
  if(!anchors.length) return;
  var main = $('#main');
  if(!main) return;
  var line = main.getBoundingClientRect().top + readerHeadH() + 26;
  var cur = Number(anchors[0].dataset.turn);
  for(var i = 0; i < anchors.length; i++){
    if(anchors[i].getBoundingClientRect().top <= line) cur = Number(anchors[i].dataset.turn);
    else break;
  }
  if(main.scrollTop + main.clientHeight >= main.scrollHeight - 4) cur = Number(anchors[anchors.length - 1].dataset.turn);
  st.turnActive = cur;
  $$('#viewReader .turn-link').forEach(function(b){ b.classList.toggle('on', Number(b.dataset.idx) === cur); });
  var list = document.querySelector('#viewReader .r-aside .turn-list');
  var on = list ? list.querySelector('.turn-link.on') : null;
  if(list && on){
    var lr = list.getBoundingClientRect(), br = on.getBoundingClientRect();
    if(br.top < lr.top) list.scrollTop += br.top - lr.top - 4;
    else if(br.bottom > lr.bottom) list.scrollTop += br.bottom - lr.bottom + 4;
  }
}
var spyRaf = 0;
function syncScrollEdge(){
  var main = $('#main');
  if(!main) return;
  main.classList.toggle('edge-top', main.scrollTop > 10);
}
function onMainScroll(){
  if(spyRaf) return;
  spyRaf = requestAnimationFrame(function(){
    spyRaf = 0;
    syncScrollEdge();
    if(state.view === 'search' && state.search.reading && state.search.detail) syncTurnSpy();
  });
}
function gotoMatch(delta){
  var st = state.search;
  if(!st.matchHits || !st.matchHits.length) return;
  st.matchPos = (st.matchPos + delta + st.matchHits.length) % st.matchHits.length;
  var hit = st.matchHits[st.matchPos];
  var msg = msgEl(hit.idx);
  $$('#viewReader .m.cur').forEach(function(el){ el.classList.remove('cur'); });
  if(msg) msg.classList.add('cur');
  var pos = $('#rmPos');
  if(pos) pos.textContent = String(st.matchPos + 1);
  scrollReaderToMatch(hit.idx);
  syncTurnSpy();
}
function renderReader(){
  var st = state.search;
  var box = $('#viewReader');
  if(!box || !st.reading) return;
  var backBtn = '<button type="button" class="btn ghost" data-act="back">← back</button>';
  if(st.errorReader){
    box.innerHTML = '<div class="r-status">' + backBtn + '<span>session:' + st.reading + '</span><span class="r-spacer"></span></div>' + noticeHtml(st.errorReader, 'err');
    return;
  }
  if(!st.detail){
    box.innerHTML = '<div class="r-status">' + backBtn + '<span>session:' + st.reading + '</span><span class="r-spacer"></span></div><div class="empty"><div class="big"><span class="spin">|</span> reading…</div></div>';
    return;
  }
  var d = st.detail;
  var si = sourceInfo(d.source);
  var chars = d.messages.reduce(function(a, m){ return a + (m.text ? m.text.length : 0); }, 0);
  var LIMIT = 18000;
  var toks = st.readerToks || [];
  var hits = matchHitsFor(d.messages, toks);
  st.matchHits = hits;
  if(!hits.length) st.matchPos = 0;
  else if(st.matchPos >= hits.length) st.matchPos = 0;
  var curHit = hits.length ? hits[st.matchPos] : null;
  var hitCount = {};
  hits.forEach(function(h){ hitCount[h.idx] = h.count; });
  var totalHits = hits.reduce(function(a, h){ return a + h.count; }, 0);
  var turns = turnModel(d.messages);
  var msgs = d.messages.map(function(m, i){
    var isUser = m.role === 'user', isSumm = m.role === 'summary';
    var label = isUser ? '[user]' : isSumm ? '[summ]' : '[asst]';
    var ln = ('00' + (i + 1)).slice(-3);
    var bodyText = m.text;
    var truncated = false;
    var hc = hitCount[i] || 0;
    if(m.text.length > LIMIT && !st.expanded[i]){ bodyText = m.text.slice(0, LIMIT); truncated = true; }
    var cls = 'm' + (isUser ? ' turn-start' : '') + (hc ? ' m-hit' : '') + (curHit && curHit.idx === i ? ' cur' : '');
    return '<div class="' + cls + '" id="msg-' + i + '"' + (isUser ? ' data-turn="' + i + '"' : '') + '><div class="m-gutter"><span class="m-role' + (isUser ? ' user' : isSumm ? ' summ' : '') + '">' + label + '</span><span class="m-no">' + ln + '</span>' + (hc ? '<span class="m-hits" title="该消息命中 ' + hc + ' 处">◆ ' + hc + '</span>' : '') + '</div>' +
      '<div><span class="m-time">' + (m.ts ? absTime(m.ts) : '—') + '</span><div class="m-body' + (isUser ? ' user' : '') + '">' + textHtml(bodyText, hc ? toks : null) + '</div>' +
      (truncated ? '<div class="m-more"><button type="button" class="sugg" data-act="expand-msg" data-idx="' + i + '">[ expand · ' + fmtNum(m.text.length) + ' chars ]</button></div>' : '') +
      '</div></div>';
  }).join('');
  var rows = [
    ['source', si.name],
    ['file', d.source_path || '—'],
    ['project', d.project || '—'],
    ['range', absTime(d.created_at) + ' → ' + absTime(d.updated_at)],
    ['messages', fmtNum(d.message_count) + ' msgs'],
    ['chars', fmtNum(chars)]
  ];
  var links = turnListHtml(turns);
  var turnFold = turns.length ? '<details class="turn-fold" id="turnFold"><summary>TURNS · ' + turns.length + '</summary><div class="turn-list">' + links + '</div></details>' : '';
  var turnPanel = turns.length ? '<section class="panel turns" aria-label="回合目录"><div class="panel-title">TURNS · ' + turns.length + '</div><div class="turn-list">' + links + '</div></section>' : '';
  var matchHtml = '';
  if(toks.length){
    if(hits.length){
      matchHtml = '<div class="r-match" id="readerMatch"><span class="rm-tag">match</span><span class="rm-q" title="' + esc(st.readerQuery) + '">“' + esc(st.readerQuery) + '”</span><span class="rm-meta"><b id="rmPos">' + (st.matchPos + 1) + '</b>/' + hits.length + ' 条消息 · 共 ' + fmtNum(totalHits) + ' 处</span><span class="r-spacer"></span><button type="button" class="rm-btn" data-act="match-prev" title="上一条命中 (p)" aria-label="上一条命中">↑</button><button type="button" class="rm-btn" data-act="match-next" title="下一条命中 (n)" aria-label="下一条命中">↓</button></div>';
    } else {
      matchHtml = '<div class="r-match none" id="readerMatch"><span class="rm-tag">match</span><span class="rm-q" title="' + esc(st.readerQuery) + '">“' + esc(st.readerQuery) + '”</span><span class="rm-meta">0 处字面命中 · 语义 / 混合结果可能不含原词</span></div>';
    }
  }
  box.innerHTML =
    '<div class="r-head"><div class="r-status">' + backBtn + '<span>session:' + d.id + '</span><span class="sep">│</span><span>' + esc(si.short) + '</span><span class="sep">│</span><span>' + fmtNum(d.message_count) + ' msgs</span><span class="sep">│</span><span>' + fmtNum(chars) + ' chars</span>' +
      '<span class="r-spacer"></span><button type="button" class="btn" data-act="copy">[copy]</button><button type="button" class="btn" data-act="export">[export .md]</button></div>' + matchHtml + '</div>' +
    '<div class="r-grid"><div><h2 class="r-title">' + esc(d.title) + '</h2>' + turnFold +
      (msgs ? '<div class="msgs">' + msgs + '</div>' : '<div class="empty"><div class="big">该会话没有可读消息</div></div>') + '</div>' +
      '<aside class="r-aside">' + turnPanel + '<section class="panel meta"><div class="panel-title">SESSION</div><div class="meta-rows">' +
      rows.map(function(r){ return '<div class="meta-row"><span class="k">' + r[0] + '</span><span class="v">' + esc(r[1]) + '</span></div>'; }).join('') +
      '</div><button type="button" class="btn" data-act="reveal">[reveal source file]</button></section></aside></div>';
  if(st.matchScroll){
    st.matchScroll = false;
    if(curHit) scrollReaderToMatch(curHit.idx);
  }
  syncTurnSpy();
}
function openSession(id, opts){
  id = Number(id);
  if(!id) return;
  var st = state.search;
  state.tray = false;
  state.ddOpen = null;
  state.helpOpen = false;
  syncDdClasses();
  var main = $('#main');
  if(state.view === 'search'){
    if(main) st.listScroll = main.scrollTop;
  } else {
    st.readerReturn = state.view;
    st.returnScroll = main ? main.scrollTop : 0;
    state.view = 'search';
    renderSearch();
  }
  st.readerToks = (opts && opts.match && st.query.trim()) ? tokens(st.query) : [];
  st.readerQuery = st.readerToks.length ? st.query.trim() : '';
  st.matchHits = []; st.matchPos = 0; st.matchScroll = false; st.turnActive = -1;
  st.reading = id; st.detail = null; st.errorReader = null; st.expanded = {};
  applyVisibility();
  renderChrome();
  renderReader();
  if(main) main.scrollTop = 0;
  invoke('get_session', { id: id }).then(function(detail){
    if(st.reading !== id) return;
    if(!detail){ toast('未找到该会话', 'warn'); backToSearch(); return; }
    st.detail = detail;
    st.matchScroll = st.readerToks.length > 0;
    renderReader();
  }).catch(function(e){
    if(st.reading !== id) return;
    st.errorReader = '读取会话失败：' + shortErr(e);
    renderReader();
  });
}
function backToSearch(rerender){
  var st = state.search;
  st.reading = null; st.detail = null; st.errorReader = null;
  st.readerToks = []; st.readerQuery = ''; st.matchHits = []; st.matchPos = 0; st.matchScroll = false; st.turnActive = -1;
  var ret = st.readerReturn;
  st.readerReturn = null;
  if(ret && ret !== 'search'){
    var top = st.returnScroll || 0;
    st.returnScroll = 0;
    applyVisibility();
    renderChrome();
    switchView(ret);
    var backMain = $('#main');
    if(backMain) backMain.scrollTop = top;
    return;
  }
  applyVisibility();
  renderChrome();
  if(rerender !== false){
    renderSearchBody();
    if(!st.hits.length && !st.loading) runSearch();
  }
  var main = $('#main');
  if(main) main.scrollTop = st.listScroll || 0;
}
function copyText(t){
  var fallback = function(){
    var ta = document.createElement('textarea');
    ta.value = t; ta.style.cssText = 'position:fixed;opacity:0';
    document.body.appendChild(ta); ta.select();
    try { document.execCommand('copy'); toast('已复制到剪贴板'); }
    catch(e){ toast('复制失败，请手动选择文本', 'warn'); }
    ta.remove();
  };
  if(navigator.clipboard && navigator.clipboard.writeText){
    navigator.clipboard.writeText(t).then(function(){ toast('已复制到剪贴板'); }, fallback);
  } else fallback();
}
function exportCurrent(){
  var d = state.search.detail;
  if(!d) return;
  invoke('export_markdown', { id: d.id }).then(function(path){
    toast('已导出 Markdown：' + path);
  }).catch(function(e){
    toast('导出失败：' + shortErr(e), 'warn');
  });
}

/* ============ 13. 设置 ============ */
function chk(key, on, act){
  return '<button type="button" class="chk" role="switch" aria-checked="' + !!on + '" data-act="' + (act || 'toggle') + '" data-key="' + key + '">' + (on ? '[x]' : '[ ]') + '</button>';
}
function cfgRow(key, desc, ctl){
  return '<div class="cfg-row"><div><div class="cfg-key">' + key + '</div><div class="cfg-desc">' + desc + '</div></div><div class="cfg-ctl">' + ctl + '</div></div>';
}
function panel(title, rows){ return '<section class="panel"><div class="panel-title">' + title + '</div>' + rows + '</section>'; }
function renderSettings(){
  var box = $('#viewSettings');
  if(!box) return;
  var head = '<div class="view-head"><div><h1 class="view-title">settings</h1><p class="view-sub">所有数据都保存在本机，不会上传到任何服务器</p></div></div>';
  var cfg = state.config;
  if(!cfg){
    box.innerHTML = head + '<div class="empty"><div class="big"><span class="spin">|</span> loading…</div><div>正在读取配置</div></div>';
    return;
  }
  var st = state.stats || { db_path: cfg.dbPath, db_size_bytes: 0 };
  var sem = state.semantic || { enabled: cfg.semantic.enabled, ready: false, provider: cfg.semantic.provider, base_url: cfg.semantic.baseUrl, model: cfg.semantic.model, has_api_key: cfg.apiKeyConfigured, total_chunks: 0, embedded_chunks: 0, embedded_sessions: 0, dim: null };
  var form = state.semanticForm || Object.assign({}, cfg.semantic);
  var intervals = [[15,'15m'],[30,'30m'],[60,'60m'],[120,'120m'],[0,'off']];
  var curIv = cfg.syncIntervalMinutes;
  if(!intervals.some(function(o){ return o[0] === curIv; })) intervals.push([curIv, curIv + 'm']);
  intervals.sort(function(a, b){ return (a[0] === 0 ? 1 : 0) - (b[0] === 0 ? 1 : 0) || a[0] - b[0]; });
  var prov = form.provider === 'ollama' ? 'ollama' : 'openai';
  var defUrl = prov === 'ollama' ? 'http://127.0.0.1:11434' : 'https://api.openai.com/v1';
  var defModel = prov === 'ollama' ? 'nomic-embed-text' : 'text-embedding-3-small';
  var semPill;
  if(!sem.ready) semPill = '<span class="st off">○ 未启用</span>';
  else if(sem.embedded_chunks > 0) semPill = '<span class="st ok">● ' + fmtNum(sem.embedded_chunks) + ' / ' + fmtNum(sem.total_chunks) + ' chunks</span>' + (sem.dim ? ' <span class="st off">' + sem.dim + 'd</span>' : '');
  else semPill = '<span class="st info">◆ 待建立索引</span>';
  var keyHint = cfg.apiKeyConfigured ? '已保存（留空保持不变）' : '可选：仅保存在本机配置';
  var intervalDesc = cfg.syncIntervalMinutes > 0 ? '定时增量同步；启动时会同步一次' : '已关闭自动同步，可手动立即同步';
  box.innerHTML = head + '<div class="cfg">' +
    panel('# 外观', cfgRow('theme', '跟随系统，或固定为浅色 / 深色', segHtml('theme', THEMES, state.theme))) +
    panel('# 后台',
      cfgRow('autostart', '登录系统后自动启动回卷并同步记忆', chk('autostart', cfg.autostart)) +
      cfgRow('close_to_tray', '点击最小化 / 关闭按钮时隐藏窗口、只保留托盘图标（再次打开即时显示；常驻内存高于销毁模式）', chk('closeToTray', cfg.closeToTray)) +
      cfgRow('sync.interval', intervalDesc,
        '<div class="select-wrap"><select class="select" id="intervalSel" aria-label="自动同步间隔">' + intervals.map(function(o){ return '<option value="' + o[0] + '"' + (o[0] === curIv ? ' selected' : '') + '>' + o[1] + '</option>'; }).join('') + '</select><span class="caret">▾</span></div>')) +
    panel('# 语义检索',
      cfgRow('semantic.enabled', '关键词检索始终可用；语义检索需要嵌入服务（OpenAI 兼容 API 或 Ollama）', chk('sem', form.enabled, 'toggle-sem')) +
      cfgRow('semantic.provider', 'OpenAI 兼容接口使用 /embeddings，Ollama 使用 /api/embed',
        '<div class="select-wrap"><select class="select" id="semProvider" aria-label="提供方"><option value="openai"' + (prov !== 'ollama' ? ' selected' : '') + '>openai</option><option value="ollama"' + (prov === 'ollama' ? ' selected' : '') + '>ollama</option></select><span class="caret">▾</span></div>') +
      cfgRow('semantic.base_url', '可留空使用默认地址', '<input class="input" id="semBaseUrl" type="text" placeholder="' + defUrl + '" value="' + esc(form.baseUrl || '') + '" spellcheck="false" autocomplete="off">') +
      cfgRow('semantic.model', '嵌入模型名称', '<input class="input" id="semModel" type="text" placeholder="' + defModel + '" value="' + esc(form.model || '') + '" spellcheck="false" autocomplete="off">') +
      cfgRow('semantic.api_key_env', '从该环境变量读取密钥（优先级低于下方直接填写的密钥）', '<input class="input" id="semKeyEnv" type="text" placeholder="SCROLLOG_EMBEDDING_API_KEY" value="' + esc(form.apiKeyEnv || '') + '" spellcheck="false" autocomplete="off">') +
      cfgRow('semantic.api_key', esc(keyHint) + '，不会显示在界面和日志中', '<input class="input" id="semKey" type="password" placeholder="' + (cfg.apiKeyConfigured ? '已保存（留空保持不变）' : '可选') + '" value="" autocomplete="new-password">') +
      cfgRow('semantic.index', esc(sem.provider) + ' · ' + esc(sem.model || '默认模型') + (sem.has_api_key ? ' · 已配置密钥' : ' · 未配置密钥'), semPill) +
      cfgRow('semantic.actions', '为已归档消息分块并生成向量；未建立索引时语义检索结果为空',
        '<button type="button" class="btn" data-act="save-semantic">[save]</button>' +
        '<button type="button" class="btn primary" data-act="index-semantic"' + (state.semanticBusy ? ' disabled' : '') + '>' + (state.semanticBusy ? '[indexing…]' : '[index]') + '</button>' +
        '<button type="button" class="btn ghost" data-act="reindex-semantic"' + (state.semanticBusy ? ' disabled' : '') + '>[rebuild]</button>')) +
    panel('# 存储',
      cfgRow('db.path', '<span class="cmd">' + esc(st.db_path || cfg.dbPath) + '</span>', '<span class="st off">sqlite</span><button type="button" class="btn" data-act="open-data-dir">[open]</button>') +
      cfgRow('db.size', '包含会话原文、全文索引与向量缓存', '<span>' + fmtBytes(st.db_size_bytes) + '</span>') +
      cfgRow('db.rebuild', '强制重新解析全部来源并重写归档，不修改原始文件', '<button type="button" class="btn" data-act="rebuild-all"' + (state.rebuilding ? ' disabled' : '') + '>' + (state.rebuilding ? '[rebuilding…]' : '[rebuild]') + '</button>')) +
    panel('# 关于',
      cfgRow('app', '回卷 · Scrollog · v' + esc(cfg.version) + ' · 本地构建 · Rust / Tauri', '<button type="button" class="btn" data-act="check-update">[check update]</button>') +
      cfgRow('mcp.connect', '选择要读取的 Agent，并为本机 Agent 一键接入 MCP，实现记忆互通', '<button type="button" class="btn" data-act="nav" data-view="connect">[ 打开连接页 ]</button>')) +
  '</div>';
}
function readSemanticForm(){
  var f = state.semanticForm || (state.semanticForm = {});
  f.enabled = !!f.enabled;
  f.provider = $('#semProvider') ? $('#semProvider').value : (f.provider || 'openai');
  f.baseUrl = $('#semBaseUrl') ? $('#semBaseUrl').value : (f.baseUrl || '');
  f.model = $('#semModel') ? $('#semModel').value : (f.model || '');
  f.apiKeyEnv = $('#semKeyEnv') ? $('#semKeyEnv').value : (f.apiKeyEnv || '');
  f.chunkChars = f.chunkChars || 800;
  f.overlapChars = f.overlapChars || 120;
  f.batchSize = f.batchSize || 16;
  return f;
}
function saveSemanticForm(silent){
  var f = readSemanticForm();
  var keyEl = $('#semKey');
  var apiKey = keyEl && keyEl.value ? keyEl.value.trim() : '';
  var payload = {
    enabled: !!f.enabled, provider: f.provider, baseUrl: f.baseUrl || '', model: f.model || '',
    apiKey: '', apiKeyEnv: f.apiKeyEnv || '', chunkChars: f.chunkChars || 800,
    overlapChars: f.overlapChars || 120, batchSize: f.batchSize || 16
  };
  return invoke('save_semantic', { semantic: payload, apiKey: apiKey || null }).then(function(view){
    state.config = view;
    state.semanticForm = Object.assign({}, view.semantic);
    return invoke('semantic_status').then(function(s){ state.semantic = s; });
  }).then(function(){
    var k = $('#semKey');
    if(k) k.value = '';
    if(!silent) toast('语义检索配置已保存');
    if(state.view === 'settings' && !state.search.reading) renderSettings();
    return state.config;
  }).catch(function(e){
    toast('保存失败：' + shortErr(e), 'warn');
    return null;
  });
}
function runSemanticIndex(force){
  if(state.semanticBusy) return;
  saveSemanticForm(true).then(function(view){
    if(!view) return;
    if(!state.semantic || !state.semantic.ready){ toast('请先启用语义检索并填写服务地址与模型', 'warn'); return; }
    state.semanticBusy = true;
    if(state.view === 'settings' && !state.search.reading) renderSettings();
    invoke('run_semantic_index', { force: !!force }).then(function(rep){
      return invoke('semantic_status').then(function(s){ state.semantic = s; return rep; });
    }).then(function(rep){
      if(rep.pending_messages === 0) toast('向量索引已是最新');
      else toast('向量索引完成 · 新建 ' + rep.created_chunks + ' 个分块 · 嵌入 ' + rep.embedded_chunks + ' 个');
      if(state.view === 'search' && state.search.query) runSearch();
    }).catch(function(e){
      toast('建立向量索引失败：' + shortErr(e), 'warn');
    }).then(function(){
      state.semanticBusy = false;
      if(state.view === 'settings' && !state.search.reading) renderSettings();
    });
  });
}
function saveSettingsPatch(patch){
  var cur = state.config;
  if(!cur) return Promise.resolve(null);
  var next = {
    syncIntervalMinutes: patch.syncIntervalMinutes != null ? patch.syncIntervalMinutes : cur.syncIntervalMinutes,
    closeToTray: patch.closeToTray != null ? patch.closeToTray : cur.closeToTray,
    autostart: patch.autostart != null ? patch.autostart : cur.autostart
  };
  return invoke('save_settings', { settings: next }).then(function(view){
    state.config = view;
    renderChrome();
    if(state.view === 'settings' && !state.search.reading) renderSettings();
    return view;
  }).catch(function(e){
    toast('保存设置失败：' + shortErr(e), 'warn');
    if(state.view === 'settings' && !state.search.reading) renderSettings();
    return null;
  });
}
function rebuildAll(){
  if(state.rebuilding) return;
  state.rebuilding = true;
  if(state.view === 'settings' && !state.search.reading) renderSettings();
  invoke('sync_all', { force: true }).then(function(report){
    state.lastReport = report;
    toast('归档已重建 · 共 ' + fmtNum(report.total_sessions) + ' 个会话 · 用时 ' + (report.duration_ms / 1000).toFixed(1) + 's');
    state.rebuilding = false;
    if(state.view === 'settings' && !state.search.reading) renderSettings();
    return refreshAll();
  }).catch(function(e){
    state.rebuilding = false;
    if(state.view === 'settings' && !state.search.reading) renderSettings();
    toast('重建失败：' + shortErr(e), 'warn');
  });
}

/* ============ 14. 托盘浮层 ============ */
function renderTray(){
  var t = $('#tray');
  if(!t) return;
  t.classList.toggle('open', state.tray);
  t.setAttribute('aria-hidden', String(!state.tray));
  var tb = $('#tbTray');
  if(tb) tb.classList.toggle('on', state.tray);
  var st = state.stats;
  var summary = '尚未同步';
  if(st && st.last_sync_at){
    var rep = state.lastReport;
    summary = relTime(st.last_sync_at) + (rep ? ' · 新增 ' + rep.added + ' · 更新 ' + rep.updated : '') + (st.last_sync_duration_ms ? ' · 耗时 ' + fmtDur(st.last_sync_duration_ms) : '');
  }
  var dotHtml = state.syncing ? '<span class="st run">● syncing</span>' : (st && st.last_sync_at ? '<span class="st ok">● synced</span>' : '<span class="st off">○ idle</span>');
  var list = state.recents.slice(0, 3).map(function(r){
    var si = sourceInfo(r.source);
    return '<button type="button" class="tray-item" data-act="open" data-id="' + r.session_id + '"><span class="ln">' + r.session_id + '</span><span><span class="ti">' + esc(r.title) + '</span><span class="tm">' + esc(si.short) + ' · ' + esc(relTime(r.updated_at)) + '</span></span></button>';
  }).join('');
  if(!list) list = '<div class="tray-tip">还没有会话。点击「立即同步」或在主窗口同步后再试。</div>';
  t.innerHTML =
    '<div class="tray-title"><span>scrollog://tray</span>' + dotHtml + '</div><div class="tray-body">' +
    '<div class="tray-sum">last sync ' + esc(summary) + '</div>' +
    '<div class="tray-search"><span class="prompt">&gt;</span><input id="trayQ" type="text" placeholder="search…" aria-label="搜索历史对话"><button type="button" data-act="tray-search">go</button></div>' +
    '<div class="tray-list">' + list + '</div>' +
    '<div class="tray-foot"><button type="button" class="btn" data-act="tray-quit">[quit]</button><button type="button" class="btn primary" data-act="tray-open-main">[open main]</button></div></div>';
}
function traySearch(){
  var inp = $('#trayQ');
  var q = inp && inp.value ? inp.value.trim() : '';
  state.tray = false;
  renderChrome();
  switchView('search', false);
  setQuery(q, true);
}

/* ============ 14b. 首次选择 / 连接（读取范围 + MCP 一键接入） ============ */
function scanSourceById(id){
  var list = state.connect.sources || state.onboardScan || state.sourcesScan || [];
  for(var i = 0; i < list.length; i++){ if(list[i].id === id) return list[i]; }
  return null;
}
function maybeShowOnboarding(){
  if(!state.config) return;
  var unset = state.config.selectedSources == null;
  if(unset && !state.onboarding){
    state.onboarding = true;
    state.onboardSel = {};
    state.onboardScan = null;
    state.onboardBusy = false;
    renderOnboarding();
    invoke('scan_sources').then(function(list){
      state.onboardScan = list || [];
      if(state.onboarding) renderOnboarding();
    }).catch(function(e){
      state.onboardScan = [];
      if(state.onboarding) renderOnboarding();
      toast('探测本机 Agent 失败：' + shortErr(e), 'warn');
    });
  } else if(!unset && state.onboarding){
    state.onboarding = false;
    renderOnboarding();
  }
}
function renderOnboarding(){
  var el = $('#onboard');
  if(!el) return;
  el.hidden = !state.onboarding;
  if(!state.onboarding) return;
  var scan = state.onboardScan;
  var body;
  if(scan == null){
    body = '<div class="ob-loading"><span class="spin">|</span> 正在探测本机 Agent…</div>';
  } else {
    var det = scan.filter(function(s){ return s.detected; });
    if(!det.length){
      body = '<div class="ob-empty">未探测到本机 Agent 数据目录。稍后可以在「连接」页重新探测。</div>';
    } else {
      body = '<div class="ob-list">' + det.map(function(s){
        var on = !!state.onboardSel[s.id];
        return '<button type="button" class="check-row ob-row" role="checkbox" aria-checked="' + on + '" data-act="onboard-toggle" data-id="' + esc(s.id) + '"><span class="check-box">x</span><span class="lbl"><span class="ob-name">' + esc(s.label) + '<span class="ob-id">' + esc(s.id) + '</span>' + (s.experimental ? ' <span class="st info">◆ 实验性</span>' : '') + '</span><span class="ob-path" title="' + esc(s.root || '') + '">' + esc(s.root || '未探测到数据目录') + '</span></span></button>';
      }).join('') + '</div>';
    }
  }
  var n = 0;
  Object.keys(state.onboardSel).forEach(function(k){ if(state.onboardSel[k]) n++; });
  el.innerHTML = '<div class="ob-scrim"></div><div class="ob-card" role="document">' +
    '<div class="ob-title"><span>FIRST RUN · 选择读取范围</span><span class="ob-kbd">之后可在「连接」页调整</span></div>' +
    '<h2 class="ob-h">选择要读取的 Agent</h2>' +
    '<p class="ob-sub">只读取你勾选的 Agent 的会话历史，勾选后会自动拉取历史记录。未勾选的不会被读取；取消勾选会同时删除它已归档的会话（原生会话文件不受影响）。</p>' +
    body +
    '<div class="ob-foot"><span class="ob-count">已选 ' + n + ' 个</span>' +
      '<button type="button" class="btn ghost" data-act="onboard-skip"' + (state.onboardBusy ? ' disabled' : '') + '>暂不读取任何 Agent</button>' +
      '<button type="button" class="btn primary" data-act="onboard-confirm"' + (state.onboardBusy || n === 0 ? ' disabled' : '') + '>' + (state.onboardBusy ? '[ 正在保存… ]' : '[ 开始读取所选 ]') + '</button></div>' +
  '</div>';
}
function confirmOnboarding(ids){
  if(state.onboardBusy) return;
  state.onboardBusy = true;
  renderOnboarding();
  invoke('set_enabled_sources', { sources: ids }).then(function(cfg){
    state.onboardBusy = false;
    state.config = cfg;
    state.onboarding = false;
    state.onboardScan = null;
    state.sourcesScan = null;
    state.connect.sources = null; state.connect.mcp = null;
    renderOnboarding();
    refreshAll();
    if(ids.length){
      toast('已开启 ' + ids.length + ' 个 Agent 的读取，开始拉取历史…');
      startSync();
    } else {
      toast('已选择不读取任何 Agent');
    }
  }).catch(function(e){
    state.onboardBusy = false;
    renderOnboarding();
    toast('保存读取范围失败：' + shortErr(e), 'warn');
  });
}
function loadConnectData(){
  var c = state.connect;
  var seq = ++state.connectSeq;
  c.loading = true; c.error = null;
  if(state.view === 'connect') renderConnect();
  Promise.all([invoke('scan_sources'), invoke('list_mcp_agents')]).then(function(res){
    if(seq !== state.connectSeq) return;
    c.sources = res[0] || [];
    c.mcp = res[1] || [];
    c.loading = false;
    if(state.view === 'connect') renderConnect();
  }).catch(function(e){
    if(seq !== state.connectSeq) return;
    c.loading = false; c.error = shortErr(e);
    if(state.view === 'connect') renderConnect();
  });
}
function renderConnect(){
  var box = $('#viewConnect');
  if(!box) return;
  var c = state.connect;
  var head = '<div class="view-head"><div><h1 class="view-title">connect</h1><p class="view-sub">选择要归档的 Agent，并让本机 Agent 一键接入 MCP，读取同一份本地记忆</p></div><button type="button" class="btn" data-act="connect-refresh"' + (c.loading ? ' disabled' : '') + '>' + (c.loading ? '[ 探测中… ]' : '[ 重新探测 ]') + '</button></div>';
  var errHtml = c.error ? noticeHtml('读取失败：' + c.error, 'err') : '';
  var body;
  if(!c.sources || !c.mcp){
    body = '<div class="empty"><div class="big"><span class="spin">|</span> loading…</div><div>正在探测本机 Agent 与 MCP 配置</div></div>';
  } else {
    var enabledIds = (state.config && state.config.selectedSources) || [];
    var srcRows = c.sources.filter(function(s){ return s.detected || enabledIds.indexOf(s.id) >= 0; });
    var notDet = c.sources.filter(function(s){ return !(s.detected || enabledIds.indexOf(s.id) >= 0); });
    var scopeHtml = srcRows.length ? srcRows.map(function(s){
      var on = enabledIds.indexOf(s.id) >= 0;
      var st = null;
      for(var i = 0; i < state.sources.length; i++){ if(state.sources[i].id === s.id) st = state.sources[i]; }
      var status = on ? '<span class="st ok">● 读取中 · ' + fmtNum(st ? st.sessions : 0) + ' 会话</span>' : '<span class="st off">○ 未启用（不读取）</span>';
      var row = '<div class="conn-item"><div class="conn-row">' +
        '<button type="button" class="chk" role="switch" aria-checked="' + on + '" data-act="scope-toggle" data-id="' + esc(s.id) + '">' + (on ? '[x]' : '[ ]') + '</button>' +
        '<div class="conn-main"><div class="conn-name">' + esc(s.label) + '<span class="conn-id">' + esc(s.id) + '</span>' + (s.experimental ? ' <span class="st info">◆ 实验性</span>' : '') + ' ' + status + '</div>' +
        '<div class="conn-path" title="' + esc(s.root || '') + '">' + esc(s.root || '未探测到数据目录') + '</div></div></div>';
      if(c.confirmOff === s.id){
        row += '<div class="conn-confirm"><span class="st warn">▲</span><span>关闭后将停止读取，并删除该 Agent 已归档的 ' + fmtNum(st ? st.sessions : 0) + ' 个会话（原生会话文件不受影响）。</span><button type="button" class="btn danger" data-act="scope-confirm-off" data-id="' + esc(s.id) + '">[ 确认关闭并删除 ]</button><button type="button" class="btn ghost" data-act="scope-cancel-off">[ 取消 ]</button></div>';
      }
      return row + '</div>';
    }).join('') : '<div class="empty"><div class="big">no agents</div><div>本机未探测到 Agent 数据目录</div></div>';
    var scopeFoot = notDet.length ? '<div class="conn-foot">未探测到：' + notDet.map(function(s){ return esc(s.label) + ' (' + esc(s.id) + ')'; }).join(' · ') + '</div>' : '';

    var mcpRows = c.mcp.filter(function(a){ return a.detected || a.connected; });
    var mcpHtml = mcpRows.length ? mcpRows.map(function(a){
      var act;
      if(!a.supported) act = '<span class="conn-id">需手动配置</span>';
      else if(a.connected) act = '<button type="button" class="btn ghost" data-act="mcp-disconnect" data-id="' + esc(a.id) + '"' + (c.busy[a.id] ? ' disabled' : '') + '>' + (c.busy[a.id] ? '[ 处理中… ]' : '[ 断开连接 ]') + '</button>';
      else act = '<button type="button" class="btn primary" data-act="mcp-connect" data-id="' + esc(a.id) + '"' + (c.busy[a.id] ? ' disabled' : '') + '>' + (c.busy[a.id] ? '[ 连接中… ]' : '[ 一键连接 ]') + '</button>';
      return '<div class="conn-item"><div class="conn-row">' +
        '<div class="conn-main"><div class="conn-name">' + esc(a.label) + '<span class="conn-id">' + esc(a.id) + '</span> ' + (a.connected ? '<span class="st ok">● 已连接</span>' : '<span class="st off">○ 未连接</span>') + (a.supported ? '' : ' <span class="st warn">▲ 需手动配置</span>') + '</div>' +
        '<div class="conn-path" title="' + esc(a.configPath || '') + '">' + esc(a.note || '') + (a.configPath ? ' · ' + esc(a.configPath) : '') + '</div></div>' +
        '<div class="conn-act">' + act + '</div></div></div>';
    }).join('') : '<div class="empty"><div class="big">no local agents</div><div>本机未探测到可接入的 Agent</div></div>';
    var mcpFoot = '';
    body = '<div class="panel conn-panel"><div class="panel-title"><span>READ SCOPE · 读取范围</span><span class="pt-hint">勾选后自动拉取历史；取消勾选会同时删除它已归档的会话</span></div><div class="conn-list">' + scopeHtml + '</div>' + scopeFoot + '</div>' +
      '<div class="panel conn-panel"><div class="panel-title"><span>MCP CONNECT · 一键连接</span><span class="pt-hint">写入配置后需重启对应 Agent 生效；连接只读，不写回原生会话</span></div><div class="conn-list">' + mcpHtml + '</div>' + mcpFoot + '<div class="conn-foot">MCP 服务器：scrollog.exe --db &lt;归档库&gt; mcp-stdio（由一键连接自动写入，无需手动复制）</div></div>';
  }
  box.innerHTML = head + errHtml + body;
}
function applyEnabledSources(ids, after){
  invoke('set_enabled_sources', { sources: ids }).then(function(cfg){
    state.config = cfg;
    state.sourcesScan = null;
    state.connect.confirmOff = null;
    state.connect.sources = null; state.connect.mcp = null;
    state.srcUi.recents = {};
    state.srcUi.open = null;
    refreshAll();
    if(after) after();
  }).catch(function(e){
    toast('更新读取范围失败：' + shortErr(e), 'warn');
  });
}

/* ============ 15. 后端刷新与事件 ============ */
var refreshPromise = null;
function refreshAll(){
  if(refreshPromise) return refreshPromise;
  refreshPromise = Promise.all([
    invoke('get_stats'), invoke('get_config'), invoke('semantic_status'), invoke('recent_sessions', { limit: 8 })
  ]).then(function(res){
    state.stats = res[0];
    state.config = res[1];
    state.semantic = res[2];
    state.recents = res[3] || [];
    if(!state.semanticForm) state.semanticForm = Object.assign({}, state.config.semantic);
    state.sources = buildSources(state.stats);
    state.projects = (state.stats && state.stats.projects) ? state.stats.projects : [];
    if(state.search.project !== 'all' && !state.projects.some(function(p){ return p.project === state.search.project; })) state.search.project = 'all';
    seedLog();
    renderAll();
    if(state.view === 'search' && !state.search.reading) runSearch();
    if(state.view === 'sources' && state.srcUi.open) loadSrcRecent(state.srcUi.open, true);
    if(state.view === 'connect' && !state.search.reading) loadConnectData();
    maybeShowOnboarding();
    return state;
  }).catch(function(e){
    console.error(e);
    toast('读取数据失败：' + shortErr(e), 'warn');
  }).then(function(r){ refreshPromise = null; return r; });
  return refreshPromise;
}
function renderAll(){
  renderChrome();
  renderSources();
  if(state.view === 'search'){
    if(state.search.reading) renderReader();
    else if(!$('#q')) renderSearch();
    else { renderSrcDD(); renderProjDD(); renderSearchBody(); }
  } else if(state.view === 'settings'){
    if(!settingsBusy()) renderSettings();
  } else if(state.view === 'connect'){
    renderConnect();
  }
}
function startSyncWhenIdle(){
  if(state.syncing){ clearTimeout(state.syncIdleTimer); state.syncIdleTimer = setTimeout(startSyncWhenIdle, 300); return; }
  startSync();
}
function startSync(){
  if(state.syncing) return;
  state.syncing = true; state.syncLabel = '正在同步…';
  state.syncProgress = null;
  renderChrome(); renderSources();
  invoke('sync_all', { force: false }).then(function(report){
    state.lastReport = report;
    state.syncProgress = null;
    var parts = [];
    if(report.added) parts.push('新增 ' + report.added);
    if(report.updated) parts.push('更新 ' + report.updated);
    if(report.removed) parts.push('移除 ' + report.removed);
    if(report.errors) parts.push(report.errors + ' 个问题');
    toast(parts.length ? '同步完成 · ' + parts.join(' · ') : '同步完成 · 没有新变化');
    state.syncing = false;
    renderChrome(); renderSources();
    return refreshAll();
  }).catch(function(e){
    state.syncing = false;
    state.syncProgress = null;
    toast('同步失败：' + shortErr(e), 'warn');
    renderChrome(); renderSources();
  });
}
function syncRow(id){
  if(state.syncingRows[id] || state.syncing) return;
  var s = sourceInfo(id);
  state.syncingRows[id] = true;
  renderSources();
  invoke('sync_source', { source: id }).then(function(rep){
    var parts = [];
    if(rep.added) parts.push('新增 ' + rep.added);
    if(rep.updated) parts.push('更新 ' + rep.updated);
    if(rep.errors) parts.push(rep.errors + ' 个问题');
    toast(s.name + ' 同步完成' + (parts.length ? ' · ' + parts.join(' · ') : ' · 没有变化'));
    delete state.syncingRows[id];
    renderSources();
    return refreshAll();
  }).catch(function(e){
    delete state.syncingRows[id];
    renderSources();
    toast(s.name + ' 同步失败：' + shortErr(e), 'warn');
  });
}
function bindBackendEvents(){
  if(!listen) return;
  listen('sync-started', function(ev){
    var p = (ev && ev.payload) || {};
    if(p.reason === 'source') return;
    state.syncing = true;
    state.syncLabel = p.reason === 'auto' ? '后台同步中…' : p.reason === 'tray' ? '托盘同步中…' : '正在同步…';
    state.syncProgress = null;
    pushLog('run', p.reason === 'auto' ? 'auto sync…' : p.reason === 'tray' ? 'tray sync…' : 'sync all…', '');
    renderChrome();
    renderSources();
  });
  listen('sync-progress', function(ev){
    var p = (ev && ev.payload) || {};
    if(!p.detected || !state.syncing) return;
    if(!state.syncProgress) state.syncProgress = { done: 0, total: 0, last: '', added: 0, updated: 0, errors: 0 };
    var sp = state.syncProgress;
    sp.done += 1;
    sp.total = state.sources.filter(function(s){ return s.status !== 'missing'; }).length || sp.done;
    sp.last = SHORT[p.source] || p.source;
    sp.added += p.added || 0;
    sp.updated += p.updated || 0;
    sp.errors = p.errors || 0;
    if(state.view === 'sources' && !state.search.reading) renderSources();
  });
  listen('sync-finished', function(ev){
    var p = (ev && ev.payload) || {};
    state.syncing = false;
    state.syncProgress = null;
    if(p.report) state.lastReport = p.report;
    if(p.report && p.report.sources){
      var lines = [];
      var now = hhmmss(Date.now());
      p.report.sources.forEach(function(sr){
        var short = SHORT[sr.source] || sr.source;
        var meta = '+' + (sr.added || 0) + ' ~' + (sr.updated || 0);
        if(sr.removed) meta += ' -' + sr.removed;
        if(sr.errors) meta += ' !' + sr.errors;
        if(!sr.detected && !sr.added && !sr.updated && !sr.errors) return;
        lines.push({ t: now, kind: sr.errors ? 'err' : 'sync', text: short, meta: meta });
      });
      var detCount = p.report.sources.filter(function(s){ return s.detected; }).length;
      lines.push({ t: now, kind: 'done', text: detCount + ' sources', meta: fmtDur(p.report.duration_ms) });
      appendLog(lines);
    }
    renderChrome();
    renderSources();
    if((p.reason === 'auto' || p.reason === 'tray') && p.report){
      var r = p.report;
      var parts = [];
      if(r.added) parts.push('新增 ' + r.added);
      if(r.updated) parts.push('更新 ' + r.updated);
      toast((p.reason === 'auto' ? '后台同步完成' : '托盘同步完成') + (parts.length ? ' · ' + parts.join(' · ') : ' · 没有变化'));
    }
    refreshAll();
  });
  listen('sync-failed', function(ev){
    var p = (ev && ev.payload) || {};
    state.syncing = false;
    state.syncProgress = null;
    pushLog('err', 'sync failed', shortErr(p.error || '未知错误').slice(0, 42));
    renderChrome(); renderSources();
    toast('同步失败：' + shortErr(p.error || '未知错误'), 'warn');
  });
  listen('source-synced', function(ev){
    var p = (ev && ev.payload) || {};
    var sr = p.report;
    if(!sr) return;
    var short = SHORT[sr.source] || sr.source;
    var meta = '+' + (sr.added || 0) + ' ~' + (sr.updated || 0);
    if(sr.removed) meta += ' -' + sr.removed;
    if(sr.errors) meta += ' !' + sr.errors;
    pushLog(sr.errors ? 'err' : 'sync', short, meta);
  });
}

/* ============ 16. 事件委托 ============ */
function closestAct(t){ return (t && t.closest) ? t.closest('[data-act]') : null; }
document.addEventListener('click', function(e){
  var el = closestAct(e.target);
  var inTray = !!(e.target.closest && e.target.closest('#tray'));
  var onTbTray = !!(e.target.closest && e.target.closest('#tbTray'));
  if(!el){
    if(state.ddOpen){ state.ddOpen = null; syncDdClasses(); }
    if(state.tray && !inTray && !onTbTray){ state.tray = false; renderChrome(); }
    return;
  }
  var act = el.dataset.act;
  var keepDd = act === 'dd' || act === 'src-toggle' || act === 'src-all' || act === 'src-clear' || act === 'proj-pick' || act === 'proj-clear';
  if(state.ddOpen && !keepDd){ state.ddOpen = null; syncDdClasses(); }
  var keepTray = act === 'tray' || act === 'open' || act === 'tray-search' || act === 'tray-quit' || act === 'tray-open-main' || inTray;
  if(state.tray && !keepTray){ state.tray = false; renderChrome(); }
  switch(act){
    case 'nav': switchView(el.dataset.view, el.dataset.view === 'search'); break;
    case 'sync': startSync(); break;
    case 'sync-row': syncRow(el.dataset.id); break;
    case 'onboard-toggle': {
      var obid = el.dataset.id;
      state.onboardSel[obid] = !state.onboardSel[obid];
      renderOnboarding();
      break;
    }
    case 'onboard-confirm': {
      var picked = [];
      (state.onboardScan || []).forEach(function(s){ if(s.detected && state.onboardSel[s.id]) picked.push(s.id); });
      confirmOnboarding(picked);
      break;
    }
    case 'onboard-skip': confirmOnboarding([]); break;
    case 'connect-refresh': loadConnectData(); break;
    case 'scope-toggle': {
      var scid = el.dataset.id;
      var curSel = (state.config && state.config.selectedSources) || [];
      if(curSel.indexOf(scid) >= 0){
        state.connect.confirmOff = scid;
        renderConnect();
      } else {
        var nextSel = curSel.slice();
        nextSel.push(scid);
        var sc = scanSourceById(scid);
        applyEnabledSources(nextSel, function(){
          toast('已开启读取：' + (sc ? sc.label : scid) + '，开始拉取历史…');
          startSyncWhenIdle();
        });
      }
      break;
    }
    case 'scope-confirm-off': {
      var offid = el.dataset.id;
      var cur2 = (state.config && state.config.selectedSources) || [];
      var next2 = cur2.filter(function(x){ return x !== offid; });
      var sc2 = scanSourceById(offid);
      applyEnabledSources(next2, function(){ toast('已停止读取并删除归档：' + (sc2 ? sc2.label : offid)); });
      break;
    }
    case 'scope-cancel-off': state.connect.confirmOff = null; renderConnect(); break;
    case 'mcp-connect': {
      var mcid = el.dataset.id;
      state.connect.busy[mcid] = true; renderConnect();
      invoke('mcp_connect', { id: mcid }).then(function(info){
        delete state.connect.busy[mcid];
        for(var mi = 0; mi < state.connect.mcp.length; mi++){ if(state.connect.mcp[mi].id === mcid) state.connect.mcp[mi] = info; }
        renderConnect();
        toast((info.label || mcid) + ' 已接入 MCP · 重启该 Agent 后生效');
      }).catch(function(err){
        delete state.connect.busy[mcid];
        renderConnect();
        toast('接入 MCP 失败：' + shortErr(err), 'warn');
      });
      break;
    }
    case 'mcp-disconnect': {
      var mdid = el.dataset.id;
      state.connect.busy[mdid] = true; renderConnect();
      invoke('mcp_disconnect', { id: mdid }).then(function(info){
        delete state.connect.busy[mdid];
        for(var di = 0; di < state.connect.mcp.length; di++){ if(state.connect.mcp[di].id === mdid) state.connect.mcp[di] = info; }
        renderConnect();
        toast((info.label || mdid) + ' 已断开 MCP 连接');
      }).catch(function(err){
        delete state.connect.busy[mdid];
        renderConnect();
        toast('断开 MCP 失败：' + shortErr(err), 'warn');
      });
      break;
    }
    case 'src-row': if(el.dataset.id) toggleSrcRow(el.dataset.id); break;
    case 'open-src-dir':
      if(el.dataset.id) invoke('reveal_source_dir', { source: el.dataset.id }).catch(function(err){ toast('无法打开来源目录：' + shortErr(err), 'warn'); });
      break;
    case 'toggle-missing':
      state.srcUi.missingOpen = !state.srcUi.missingOpen;
      try { localStorage.setItem('scrollog-missing-open', state.srcUi.missingOpen ? '1' : '0'); } catch(_) {}
      renderSources();
      break;
    case 'recent-all':
      state.search.query = '';
      state.search.sources = []; state.search.project = 'all'; state.search.range = 'all';
      switchView('search', false);
      break;
    case 'theme': {
      state.theme = effectiveTheme() === 'dark' ? 'light' : 'dark';
      applyTheme(); renderChrome();
      if(state.view === 'settings' && !state.search.reading) renderSettings();
      break;
    }
    case 'tray': state.tray = !state.tray; renderChrome(); break;
    case 'tray-search': traySearch(); break;
    case 'tray-open-main':
      state.tray = false; renderChrome();
      invoke('show_main_window').catch(function(){});
      break;
    case 'tray-quit':
      state.tray = false; renderChrome();
      invoke('quit_app').catch(function(err){ toast('退出失败：' + shortErr(err), 'warn'); });
      break;
    case 'win': {
      var w = currentWindow();
      if(!w){ toast('当前不在桌面窗口中'); break; }
      var kind = el.dataset.win;
      var toTray = !state.config || state.config.closeToTray !== false;
      var pr = kind === 'min' ? (toTray ? w.hide() : w.minimize()) : kind === 'max' ? w.toggleMaximize() : w.close();
      Promise.resolve(pr).catch(function(err){ toast('窗口操作失败：' + shortErr(err), 'warn'); });
      break;
    }
    case 'seg': {
      var seg = el.closest('.seg');
      var btns = seg ? seg.querySelectorAll('button') : [];
      for(var i = 0; i < btns.length; i++) btns[i].setAttribute('aria-pressed', String(btns[i] === el));
      var v = el.dataset.value, sk = el.dataset.seg;
      if(sk === 'mode'){ state.search.mode = v; runSearch(); }
      else if(sk === 'range'){ state.search.range = v; runSearch(); }
      else if(sk === 'theme'){ state.theme = v; applyTheme(); renderChrome(); }
      break;
    }
    case 'dd': state.ddOpen = state.ddOpen === el.dataset.dd ? null : el.dataset.dd; syncDdClasses(); break;
    case 'src-toggle': {
      var sid = el.dataset.id;
      var arr = state.search.sources;
      var idx = arr.indexOf(sid);
      if(idx >= 0) arr.splice(idx, 1); else arr.push(sid);
      renderSrcDD();
      runSearch();
      break;
    }
    case 'src-all':
      state.search.sources = state.sources.filter(function(s){ return s.status !== 'missing' || s.sessions > 0; }).map(function(s){ return s.id; });
      renderSrcDD(); runSearch();
      break;
    case 'src-clear': state.search.sources = []; renderSrcDD(); runSearch(); break;
    case 'proj-pick':
      state.search.project = el.dataset.value || 'all';
      state.ddOpen = null; syncDdClasses(); renderProjDD(); runSearch();
      break;
    case 'proj-clear':
      state.search.project = 'all';
      state.ddOpen = null; syncDdClasses(); renderProjDD(); runSearch();
      break;
    case 'reset-filters':
      state.search.sources = []; state.search.project = 'all'; state.search.range = 'all';
      state.ddOpen = null;
      renderSearch(); runSearch();
      break;
    case 'sugg': setQuery(el.dataset.q, true); break;
    case 'clear-q': setQuery('', true); break;
    case 'open': {
      var oid = el.dataset.id;
      if(!oid) break;
      var isHit = el.classList.contains('hit');
      if(isHit && splitOn()){
        var hix = Number(el.dataset.idx);
        if(isFinite(hix)) selectHit(hix, false);
      } else {
        var fromSearch = !!(state.view === 'search' && !state.search.reading && !el.closest('#tray') && (isHit || el.closest('#searchPreview')));
        state.tray = false;
        openSession(oid, { match: fromSearch });
      }
      break;
    }
    case 'help-close': state.helpOpen = false; renderHelp(); break;
    case 'back': backToSearch(); break;
    case 'turn': {
      var tidx = Number(el.dataset.idx);
      if(isFinite(tidx)){
        var fold = el.closest('details.turn-fold');
        if(fold) fold.open = false;
        scrollReaderToIdx(tidx);
        syncTurnSpy();
      }
      break;
    }
    case 'match-prev': gotoMatch(-1); break;
    case 'match-next': gotoMatch(1); break;
    case 'expand-msg': {
      var eidx = Number(el.dataset.idx);
      if(state.search.detail && isFinite(eidx)){
        state.search.expanded[eidx] = true;
        var main = $('#main');
        var top = main ? main.scrollTop : 0;
        renderReader();
        if(main) main.scrollTop = top;
        syncTurnSpy();
      }
      break;
    }
    case 'copy': if(state.search.detail) copyText(detailToText(state.search.detail)); break;
    case 'export': exportCurrent(); break;
    case 'reveal':
      if(state.search.detail) invoke('reveal_session', { id: state.search.detail.id }).catch(function(err){ toast('无法定位原始文件：' + shortErr(err), 'warn'); });
      break;
    case 'toggle': {
      var tkey = el.dataset.key;
      if(!state.config) break;
      var next = !state.config[tkey];
      el.setAttribute('aria-checked', String(next));
      el.textContent = next ? '[x]' : '[ ]';
      var patch = {};
      patch[tkey] = next;
      saveSettingsPatch(patch).then(function(view){
        if(!view) return;
        var on = !!view[tkey];
        if(tkey === 'autostart') toast(on ? '开机自启已开启' : '开机自启已关闭');
        else if(tkey === 'closeToTray') toast(on ? '关闭窗口时将保留在托盘' : '关闭窗口时将退出应用');
      });
      break;
    }
    case 'toggle-sem': {
      var f = readSemanticForm();
      f.enabled = !f.enabled;
      el.setAttribute('aria-checked', String(!!f.enabled));
      el.textContent = f.enabled ? '[x]' : '[ ]';
      break;
    }
    case 'save-semantic': saveSemanticForm(false); break;
    case 'index-semantic': runSemanticIndex(false); break;
    case 'reindex-semantic': runSemanticIndex(true); break;
    case 'open-data-dir': invoke('reveal_data_dir').catch(function(err){ toast('无法打开数据目录：' + shortErr(err), 'warn'); }); break;
    case 'rebuild-all': rebuildAll(); break;
    case 'check-update': toast('当前已是最新版本 v' + (state.config ? state.config.version : '—')); break;
  }
});
document.addEventListener('dblclick', function(e){
  if(e.target.closest && e.target.closest('[data-tauri-drag-region]') && !e.target.closest('button')){
    var w = currentWindow();
    if(w) Promise.resolve(w.toggleMaximize()).catch(function(){});
  }
});
document.addEventListener('change', function(e){
  var t = e.target;
  if(t.id === 'intervalSel'){
    var v = Number(t.value) || 0;
    saveSettingsPatch({ syncIntervalMinutes: v }).then(function(view){
      if(view) toast(v > 0 ? '自动同步间隔已改为 ' + v + ' 分钟' : '自动同步已关闭');
    });
  } else if(t.id === 'semProvider'){
    var f = readSemanticForm();
    f.provider = t.value;
    if(state.view === 'settings' && !state.search.reading) renderSettings();
  } else if(t.id === 'semBaseUrl' || t.id === 'semModel' || t.id === 'semKeyEnv'){
    readSemanticForm();
  }
});
var debounceTimer;
document.addEventListener('input', function(e){
  var t = e.target;
  if(t.id === 'q'){
    state.search.query = t.value;
    var c = $('#clearQ');
    if(c) c.hidden = !t.value;
    clearTimeout(debounceTimer);
    debounceTimer = setTimeout(runSearch, 160);
  } else if(t.id === 'semBaseUrl' || t.id === 'semModel' || t.id === 'semKeyEnv'){
    readSemanticForm();
  }
});
document.addEventListener('keydown', function(e){
  var st = state.search;
  if(e.key === 'Escape'){
    if(state.onboarding) return;
    if(state.helpOpen){ state.helpOpen = false; renderHelp(); return; }
    if(state.tray){ state.tray = false; renderChrome(); return; }
    if(state.ddOpen){ state.ddOpen = null; syncDdClasses(); return; }
    if(st.reading){ backToSearch(); return; }
    return;
  }
  if(state.onboarding) return;
  if(state.helpOpen && e.key !== '?' && e.key !== 'Enter') return;
  if(e.key === 'Enter' && e.target && e.target.id === 'trayQ'){ traySearch(); return; }
  var t = e.target;
  if(t && t.matches && t.matches('.check-row, .trow[data-act]') && (e.key === 'Enter' || e.key === ' ')){ e.preventDefault(); t.click(); return; }
  if(state.view === 'search' && !st.reading && !state.ddOpen && !state.helpOpen && !e.ctrlKey && !e.metaKey && !e.altKey){
    if(e.key === 'ArrowDown' || e.key === 'ArrowUp'){ e.preventDefault(); moveSel(e.key === 'ArrowDown' ? 1 : -1); return; }
    if(e.key === 'Enter'){
      if(t && t.classList && t.classList.contains('hit') && t.dataset.id){ e.preventDefault(); openSession(t.dataset.id, { match: true }); return; }
      if(t && t.id === 'q'){ e.preventDefault(); openSelected(); return; }
    }
  }
  var typing = (t && t.matches && t.matches('input,textarea,select')) || (t && t.isContentEditable);
  if(typing || e.ctrlKey || e.metaKey || e.altKey) return;
  if((e.key === 'n' || e.key === 'p') && state.view === 'search' && st.reading && st.detail && st.matchHits.length){
    e.preventDefault();
    gotoMatch(e.key === 'n' ? 1 : -1);
    return;
  }
  if(e.key === '1'){ e.preventDefault(); switchView('sources'); }
  else if(e.key === '2'){ e.preventDefault(); switchView('search', true); }
  else if(e.key === '3'){ e.preventDefault(); switchView('settings'); }
  else if(e.key === '4'){ e.preventDefault(); switchView('connect'); }
  else if(e.key === '/'){
    e.preventDefault();
    if(state.view === 'search' && !st.reading){ var qi = $('#q'); if(qi) qi.focus(); }
    else switchView('search', true);
  }
  else if(e.key === '?'){ state.helpOpen = !state.helpOpen; if(state.helpOpen) state.tray = false; renderHelp(); renderChrome(); }
  else if(e.key === 'j' || e.key === 'k'){
    if(state.view === 'search' && !st.reading && !state.helpOpen) moveSel(e.key === 'j' ? 1 : -1);
  }
  else if(e.key === 't'){ state.tray = !state.tray; renderChrome(); }
  else if(e.key === 'd'){
    state.theme = effectiveTheme() === 'dark' ? 'light' : 'dark';
    applyTheme(); renderChrome();
    if(state.view === 'settings' && !st.reading) renderSettings();
  }
});
document.addEventListener('dblclick', function(e){
  var t = e.target;
  var hit = (t && t.closest) ? t.closest('.hit') : null;
  if(hit && hit.dataset.id && state.view === 'search' && !state.search.reading && splitOn()) openSession(hit.dataset.id, { match: true });
});

/* ============ 17. 初始化 ============ */
var HELP_ROWS = [
  ['1 / 2 / 3 / 4', '切换 来源 / 搜索 / 设置 / 连接'],
  ['/', '聚焦搜索输入框'],
  ['↑ ↓ 或 j k', '在结果中移动，右侧实时预览'],
  ['⏎', '打开选中的会话'],
  ['n / p', '阅读器内跳到下 / 上一条命中'],
  ['单击 / 双击', '单击选中并预览；双击、⏎ 或预览里的按钮打开'],
  ['Esc', '关闭浮层 / 从阅读器返回'],
  ['t', '开关托盘小窗'],
  ['d', '切换深色 / 浅色主题'],
  ['?', '显示 / 关闭本快捷键表']
];
function renderHelp(){
  var el = $('#help');
  if(!el) return;
  el.hidden = !state.helpOpen;
  if(!state.helpOpen) return;
  el.innerHTML = '<div class="help-scrim" data-act="help-close"></div><div class="help-card" role="document"><div class="help-title"><span>KEYBOARD</span><button type="button" class="btn ghost" data-act="help-close">[ esc ]</button></div>' +
    HELP_ROWS.map(function(r){ return '<div class="help-row"><span class="kbd">' + esc(r[0]) + '</span><span>' + esc(r[1]) + '</span></div>'; }).join('') + '</div>';
}
function init(){
  applyTheme();
  syncWindowMaterial();
  renderNav();
  renderLog();
  renderSideSync();
  renderStatus();
  renderTray();
  renderHelp();
  renderSources();
  renderSettings();
  var mainEl = $('#main');
  if(mainEl) mainEl.addEventListener('scroll', onMainScroll, { passive: true });
  syncScrollEdge();
  bindBackendEvents();
  if(splitMq && splitMq.addEventListener){
    splitMq.addEventListener('change', function(){
      if(state.view === 'search' && !state.search.reading && state.search.sel >= 0) selectHit(state.search.sel, false);
    });
  }
  refreshAll();
}
init();
})();
