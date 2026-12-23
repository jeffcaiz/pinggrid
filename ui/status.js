(() => {
  const $ = (s, root = document) => root.querySelector(s);
  const el = (tag, cls, text) => {
    const n = document.createElement(tag);
    if (cls) n.className = cls;
    if (text !== undefined) n.textContent = text;
    return n;
  };
  const pad2 = (n) => String(n).padStart(2, '0');
  const metaBase = document.querySelector('meta[name="pinggrid-api-base"]');
  const API_BASE = String(window.PINGGRID_API_BASE ?? (metaBase ? metaBase.content : '') ?? '').replace(/\/+$/, '');
  if (window.parent !== window) document.querySelectorAll('a.nav-link').forEach((a) => a.remove());

  let token = new URLSearchParams(location.search).get('token') || localStorage.getItem('token') || '';
  const qs = new URLSearchParams(location.search);
  if (qs.has('token')) {
    localStorage.setItem('token', token);
    qs.delete('token');
    const rest = qs.toString();
    history.replaceState(null, '', location.pathname + (rest ? '?' + rest : '') + location.hash);
  }

  const connDot = $('#conn-dot');
  const updatedEl = $('#updated');
  const statusEl = $('#status');
  const tokenModal = $('#token-modal');
  const tokenInput = $('#token-input');
  const tokenMsg = $('#token-msg');
  let inFlight = false;
  let lastData = null;
  let onlyBad = false;

  const fmtUs = (us) => {
    us = Number(us) || 0;
    if (us <= 0) return '—';
    if (us >= 1e6) return (us / 1e6).toFixed(2) + ' s';
    if (us >= 1e3) return (us / 1e3).toFixed(us >= 1e5 ? 0 : 1) + ' ms';
    return us + ' µs';
  };
  const fmtLoss = (loss) => {
    loss = Number(loss) || 0;
    if (loss <= 0) return '0%';
    if (loss >= 99.95) return '100%';
    return (loss < 10 ? loss.toFixed(1) : loss.toFixed(0)) + '%';
  };
  const clock = (d = new Date()) => `${pad2(d.getHours())}:${pad2(d.getMinutes())}:${pad2(d.getSeconds())}`;
  const timeFull = (ts) => {
    if (!ts) return '—';
    const d = new Date(ts * 1000);
    return `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())} ${pad2(d.getHours())}:${pad2(d.getMinutes())}:${pad2(d.getSeconds())}`;
  };
  const fmtAgo = (ts) => {
    if (!ts) return '—';
    const d = Math.max(0, Math.floor(Date.now() / 1000 - ts));
    if (d < 5) return '刚刚';
    if (d < 60) return d + ' 秒前';
    if (d < 3600) return Math.floor(d / 60) + ' 分钟前';
    if (d < 86400) return Math.floor(d / 3600) + ' 小时前';
    return Math.floor(d / 86400) + ' 天前';
  };
  const fmtUptime = (s) => {
    s = Math.max(0, Math.floor(Number(s) || 0));
    const d = Math.floor(s / 86400);
    const h = Math.floor((s % 86400) / 3600);
    const m = Math.floor((s % 3600) / 60);
    const sec = s % 60;
    if (d) return `${d} 天 ${h} 小时`;
    if (h) return `${h} 小时 ${m} 分`;
    if (m) return `${m} 分 ${sec} 秒`;
    return `${sec} 秒`;
  };
  const fmtBytes = (n) => {
    n = Number(n) || 0;
    if (n < 1024) return n + ' B';
    if (n < 1048576) return (n / 1024).toFixed(1) + ' KiB';
    return (n / 1048576).toFixed(2) + ' MiB';
  };
  const stateText = { ok: '正常', warn: '丢包', down: '不通', stale: '数据过期', error: '探测异常', idle: '等待' };

  function showTokenModal(invalid) {
    if (!tokenModal.classList.contains('hidden')) return;
    tokenMsg.textContent = invalid ? '令牌无效，请重新输入。' : '输入配置中的 token（也可用 ?token=... 打开页面）。';
    tokenMsg.classList.toggle('err-text', !!invalid);
    tokenModal.classList.remove('hidden');
    tokenInput.focus();
  }
  $('#token-form').addEventListener('submit', (e) => {
    e.preventDefault();
    token = tokenInput.value.trim();
    localStorage.setItem('token', token);
    tokenInput.value = '';
    tokenModal.classList.add('hidden');
    refresh();
  });
  $('#refresh').addEventListener('click', () => { inFlight = false; refresh(); });
  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape' && !tokenModal.classList.contains('hidden')) tokenModal.classList.add('hidden');
  });

  async function api(path) {
    const headers = token ? { Authorization: 'Bearer ' + token } : {};
    const r = await fetch(API_BASE + path, { headers, cache: 'no-store' });
    if (r.status === 401) {
      showTokenModal(!!token);
      throw new Error('401');
    }
    if (!r.ok) throw new Error('HTTP ' + r.status);
    return r.json();
  }

  function kv(parent, label, value, title) {
    const row = el('div', 'kv');
    row.append(el('span', 'k', label));
    const v = typeof value === 'string' ? el('span', 'v', value) : value;
    if (title) v.title = title;
    row.append(v);
    parent.append(row);
  }

  function card(title, cls) {
    const c = el('section', 'status-card' + (cls ? ' ' + cls : ''));
    c.append(el('h2', '', title));
    return c;
  }

  function egressText(e) {
    if (!e) return '默认';
    const parts = [];
    if (e.device) parts.push('dev=' + e.device);
    if (e.mark != null) parts.push('mark=' + e.mark);
    if (e.dscp != null) parts.push('dscp=' + e.dscp);
    if (e.tos != null) parts.push('tos=' + e.tos);
    if (e.source) parts.push('src=' + e.source);
    return parts.length ? parts.join(' · ') : '默认';
  }

  function render(data) {
    lastData = data;
    statusEl.replaceChildren();
    const t = data.targets || {};
    const alerts = data.alerts || {};
    const storage = data.storage || {};

    const toolbar = el('div', 'status-toolbar');
    const filter = el('label', 'filter');
    const cb = el('input');
    cb.type = 'checkbox';
    cb.checked = onlyBad;
    cb.addEventListener('change', () => {
      onlyBad = cb.checked;
      if (lastData) render(lastData);
    });
    filter.append(cb, document.createTextNode(' 仅显示异常/过期目标'));
    toolbar.append(filter);
    statusEl.append(toolbar);

    const grid = el('div', 'status-grid');
    const svc = card('服务');
    kv(svc, '版本', 'v' + (data.version || '?'));
    kv(svc, '运行时间', fmtUptime(data.uptime_s));
    kv(svc, '目标数', String(t.total ?? 0));
    kv(svc, '当前告警', String(alerts.firing ?? 0));
    grid.append(svc);

    const tf = card('目标状态');
    tf.append(el('div', 'summary'));
    const chips = [
      ['ok', '正常', t.ok || 0],
      ['warn', '丢包', t.warn || 0],
      ['down', '不通', t.down || 0],
      ['stale', '过期', t.stale || 0],
      ['stale', '探测异常', t.error || 0],
      ['', '等待', t.idle || 0],
    ];
    for (const [cls, label, n] of chips) {
      if (!n) continue;
      const c = el('span', 'chip' + (cls ? ' ' + cls : ''));
      c.append(document.createTextNode(label + ' '), el('b', '', String(n)));
      tf.append(c);
    }
    grid.append(tf);

    const st = card('存储');
    if (!storage.enabled) {
      kv(st, '状态', '未启用（仅内存）');
    } else {
      const flushState = storage.last_flush_at
        ? (storage.last_flush_ok ? '成功' : '失败')
        : '尚未刷新';
      kv(st, '最近刷新', flushState + (storage.last_flush_at ? ' · ' + fmtAgo(storage.last_flush_at) : ''), timeFull(storage.last_flush_at));
      kv(st, '数据目录', storage.dir || '—', storage.dir || '');
      kv(st, '刷新间隔', (storage.flush_interval_s ?? '—') + ' 秒 · fsync ' + (storage.fsync ? '开' : '关'));
      kv(st, '待写 / 重试', fmtBytes(storage.pending_bytes) + ' / ' + fmtBytes(storage.deferred_bytes));
      kv(st, '最近清理', fmtAgo(storage.last_sweep_at), timeFull(storage.last_sweep_at));
      if (storage.last_flush_error) kv(st, '最近错误', storage.last_flush_error);
    }
    grid.append(st);

    const al = card('通知');
    kv(al, 'Webhook', alerts.webhook_configured ? '已配置' : '未配置');
    kv(al, '投递状态', alerts.enabled ? '启用' : '未启用');
    if (alerts.last_ok_at) kv(al, '最近成功', fmtAgo(alerts.last_ok_at), timeFull(alerts.last_ok_at));
    kv(al, '尝试 / 失败', `${alerts.attempts ?? 0} / ${alerts.failures ?? 0}`);
    if (alerts.last_error) kv(al, '最近错误', alerts.last_error, timeFull(alerts.last_error_at));
    grid.append(al);
    statusEl.append(grid);

    const tableWrap = el('div', 'status-table-wrap');
    const table = el('table', 'status-table');
    const thead = el('tr');
    for (const h of ['状态', '目标', '探测', '实际 IP / 出口', '最近采样', '丢包 / 延迟', '详情']) {
      thead.append(el('th', '', h));
    }
    const head = el('thead');
    head.append(thead);
    const body = el('tbody');
    const items = (t.items || []).filter((x) => !onlyBad || x.state !== 'ok');
    if (!items.length) {
      const tr = el('tr');
      const td = el('td', 'empty-state', onlyBad ? '没有异常目标' : '暂无监控目标');
      td.colSpan = 7;
      tr.append(td);
      body.append(tr);
    }
    for (const x of items) {
      const tr = el('tr', 'row-' + (x.state || 'idle'));
      const stTd = el('td');
      const badge = el('span', 'badge ' + (x.state || 'idle'), stateText[x.state] || x.state || '—');
      badge.title = x.error || '';
      stTd.append(badge);
      tr.append(stTd);

      const nameTd = el('td');
      nameTd.append(el('div', 'name', x.name || ''), el('div', 'sub', x.group || ''));
      tr.append(nameTd);

      const probeTd = el('td');
      probeTd.append(el('div', '', (x.probe || '').toUpperCase()), el('div', 'sub', x.address || ''));
      tr.append(probeTd);

      const netTd = el('td');
      netTd.append(el('div', 'mono', x.resolved_ip || '—'), el('div', 'sub', egressText(x.egress)));
      tr.append(netTd);

      const seen = x.last_complete || x.last;
      const lastTd = el('td');
      lastTd.append(
        el('div', '', seen ? fmtAgo(seen) : '—'),
        el('div', 'sub', x.last ? `${x.interval_s ?? '—'}s 周期 · ${x.recv}/${x.sent}` : '等待首次采样')
      );
      if (seen) lastTd.title = timeFull(seen);
      tr.append(lastTd);

      const statTd = el('td');
      statTd.append(el('div', '', fmtLoss(x.loss_pct)), el('div', 'sub', fmtUs(x.median_us)));
      tr.append(statTd);

      const detailTd = el('td', 'detail');
      const parts = [];
      if (x.alerting) parts.push('告警中');
      if (x.stale) parts.push('数据过期');
      if (x.error) parts.push(x.error);
      if (x.timeout_s != null) parts.push(`timeout ${x.timeout_s}s`);
      const detail = el('span', '', parts.join(' · ') || '—');
      if (x.error) detail.title = x.error;
      detailTd.append(detail);
      tr.append(detailTd);
      body.append(tr);
    }
    table.append(head, body);
    tableWrap.append(table);
    statusEl.append(tableWrap);
  }

  async function refresh() {
    if (inFlight) return;
    inFlight = true;
    try {
      const data = await api('/api/status');
      render(data);
      connDot.className = 'conn-dot ok';
      updatedEl.textContent = '更新于 ' + clock();
    } catch (e) {
      connDot.className = 'conn-dot err';
      if (String(e.message) !== '401') {
        updatedEl.textContent = '更新失败 · ' + clock();
        if (!lastData) statusEl.replaceChildren(el('div', 'empty-state', '无法获取状态：' + e.message));
      }
    } finally {
      inFlight = false;
    }
  }

  setInterval(() => { if (!document.hidden) refresh(); }, 10000);
  document.addEventListener('visibilitychange', () => { if (!document.hidden) refresh(); });
  refresh();
})();
