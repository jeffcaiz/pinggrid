(() => {
  const $ = (s, root = document) => root.querySelector(s);
  const el = (tag, cls, text) => {
    const n = document.createElement(tag);
    if (cls) n.className = cls;
    if (text !== undefined) n.textContent = text;
    return n;
  };
  const pad2 = (n) => String(n).padStart(2, '0');
  if (window.parent !== window) document.querySelectorAll('a.nav-link').forEach((a) => a.remove());
  const metaBase = document.querySelector('meta[name="pinggrid-api-base"]');
  const API_BASE = String(window.PINGGRID_API_BASE ?? (metaBase ? metaBase.content : '') ?? '').replace(/\/+$/, '');

  // token: ?token=... wins, then localStorage
  let token = new URLSearchParams(location.search).get('token') || localStorage.getItem('token') || '';
  const qs = new URLSearchParams(location.search);
  if (qs.has('token')) {
    localStorage.setItem('token', token);
    qs.delete('token');
    const rest = qs.toString();
    history.replaceState(null, '', location.pathname + (rest ? '?' + rest : '') + location.hash);
  }

  let bucket = localStorage.getItem('pg_bucket') || 'raw';
  let windowSec = +(localStorage.getItem('pg_window') || 7200);
  const rangeBtns = [...document.querySelectorAll('#ranges button')];
  if (!rangeBtns.some((b) => b.dataset.bucket === bucket && +b.dataset.window === windowSec)) {
    bucket = 'raw';
    windowSec = 7200;
  }
  const applyRangeUI = () => rangeBtns.forEach((b) => b.classList.toggle('on', b.dataset.bucket === bucket && +b.dataset.window === windowSec));
  applyRangeUI();

  // ---- formatting ----
  const fmtUs = (us) => {
    us = Number(us) || 0;
    if (us <= 0) return '—';
    if (us >= 1e6) return (us / 1e6).toFixed(2) + ' s';
    if (us >= 1e3) return (us / 1e3).toFixed(us >= 1e5 ? 0 : 1) + ' ms';
    return us + ' µs';
  };
  const axisLabel = (us) => (us >= 1e6 ? '1s' : us >= 1e5 ? '100ms' : us >= 1e4 ? '10ms' : us >= 1e3 ? '1ms' : '0.1ms');
  const fmtLoss = (loss) => {
    loss = Number(loss) || 0;
    if (loss <= 0) return '0%';
    if (loss >= 99.95) return '100%';
    return (loss < 10 ? loss.toFixed(1) : loss.toFixed(0)) + '%';
  };
  const timeLabel = (ts, win) => {
    const d = new Date(ts * 1000);
    return win > 86400 ? `${pad2(d.getMonth() + 1)}-${pad2(d.getDate())} ${pad2(d.getHours())}:${pad2(d.getMinutes())}` : `${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
  };
  const timeFull = (ts) => {
    const d = new Date(ts * 1000);
    return `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())} ${pad2(d.getHours())}:${pad2(d.getMinutes())}:${pad2(d.getSeconds())}`;
  };
  const clock = (d = new Date()) => `${pad2(d.getHours())}:${pad2(d.getMinutes())}:${pad2(d.getSeconds())}`;
  const fmtAgo = (ts) => {
    if (!ts) return '';
    const d = Math.max(0, Math.floor(Date.now() / 1000 - ts));
    if (d < 5) return '刚刚';
    if (d < 60) return d + ' 秒前';
    if (d < 3600) return Math.floor(d / 60) + ' 分钟前';
    if (d < 86400) return Math.floor(d / 3600) + ' 小时前';
    return Math.floor(d / 86400) + ' 天前';
  };

  // ---- chart ----
  class SmokeChart {
    constructor(canvas, tip) {
      this.canvas = canvas;
      this.tip = tip;
      this.points = [];
      this.windowSec = 7200;
      this.valueLabel = '中位';
      this.hover = null;
      canvas.addEventListener('mousemove', (e) => this.onMove(e));
      canvas.addEventListener('mouseleave', () => { this.hover = null; this.hideTip(); this.draw(); });
    }
    hideTip() { this.tip.classList.add('hidden'); }
    setData(points, windowSec) {
      this.points = points || [];
      this.windowSec = windowSec;
      this.hover = null;
      this.hideTip();
      this.draw();
    }
    onMove(e) {
      if (!this.geo || !this.points.length) return;
      const r = this.canvas.getBoundingClientRect();
      const mx = e.clientX - r.left;
      const { w, L, pw } = this.geo;
      if (mx < L - 6 || mx > L + pw + 6) { this.hover = null; this.hideTip(); this.draw(); return; }
      const now = Math.floor(Date.now() / 1000);
      const t0 = now - this.windowSec;
      const ts = t0 + (Math.max(L, Math.min(L + pw, mx)) - L) / pw * this.windowSec;
      let best = null, bd = Infinity;
      for (const p of this.points) {
        if (p[0] < t0 - 1 || p[0] > now + 1) continue;
        const d = Math.abs(p[0] - ts);
        if (d < bd) { bd = d; best = p; }
      }
      if (!best) { this.hover = null; this.hideTip(); this.draw(); return; }
      this.hover = best;
      this.draw();
      const lines = [timeFull(best[0]), this.valueLabel + '  ' + fmtUs(best[1]), '丢包  ' + fmtLoss(best[4])];
      if (best[2] > 0) lines.push('范围  ' + fmtUs(best[2]) + ' – ' + fmtUs(best[3]));
      this.tip.textContent = lines.join('\n');
      this.tip.classList.remove('hidden');
      const hx = this.geo.L + ((best[0] - t0) / this.windowSec) * pw;
      const tw = this.tip.offsetWidth || 140;
      this.tip.style.left = Math.max(4, Math.min(w - tw - 4, hx - tw / 2)) + 'px';
      this.tip.style.top = '4px';
    }
    draw() {
      const c = this.canvas;
      const dpr = window.devicePixelRatio || 1;
      const w = Math.max(60, c.clientWidth), h = Math.max(40, c.clientHeight);
      if (c.width !== Math.round(w * dpr) || c.height !== Math.round(h * dpr)) {
        c.width = Math.round(w * dpr);
        c.height = Math.round(h * dpr);
      }
      const ctx = c.getContext('2d');
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, w, h);
      const L = 42, R = 8, T = 6, B = 16;
      const pw = w - L - R, ph = h - T - B;
      this.geo = { w, h, L, R, T, B, pw, ph };
      if (pw < 20 || ph < 20) return;
      const now = Math.floor(Date.now() / 1000);
      const t0 = now - this.windowSec, t1 = now;
      const xOf = (ts) => L + ((ts - t0) / this.windowSec) * pw;
      const yOf = (us) => {
        const lo = 1e2, hi = 2e6;
        const v = Math.min(hi, Math.max(lo, us));
        return T + ph - ((Math.log10(v) - Math.log10(lo)) / (Math.log10(hi) - Math.log10(lo))) * ph;
      };

      ctx.font = '10px ui-monospace, SFMono-Regular, Menlo, Consolas, monospace';
      for (const us of [1e2, 1e3, 1e4, 1e5, 1e6]) {
        const y = Math.round(yOf(us)) + 0.5;
        ctx.strokeStyle = 'rgba(255,255,255,0.055)';
        ctx.beginPath(); ctx.moveTo(L, y); ctx.lineTo(L + pw, y); ctx.stroke();
        ctx.fillStyle = 'rgba(165,180,200,0.75)';
        ctx.fillText(axisLabel(us), 4, y + 3);
      }
      ctx.fillStyle = 'rgba(165,180,200,0.65)';
      for (let i = 0; i <= 3; i++) {
        const ts = t0 + (t1 - t0) * i / 3;
        const label = timeLabel(ts, this.windowSec);
        const tw = ctx.measureText(label).width;
        let x = xOf(ts) - tw / 2;
        if (i === 0) x = L;
        if (i === 3) x = L + pw - tw;
        ctx.fillText(label, x, h - 3);
      }

      const pts = this.points.filter((p) => p[0] >= t0 - 1 && p[0] <= t1 + 1);
      if (!pts.length) {
        ctx.fillStyle = 'rgba(160,170,190,0.55)';
        ctx.font = '12px system-ui, sans-serif';
        ctx.textAlign = 'center';
        ctx.fillText('暂无数据', L + pw / 2, T + ph / 2);
        ctx.textAlign = 'left';
        return;
      }
      let step = this.windowSec / 60;
      if (pts.length > 1) {
        const d = pts[1][0] - pts[0][0];
        if (d > 0) step = d;
      }
      const bw = Math.max(1.5, Math.min(24, (pw / this.windowSec) * step * 0.85));

      for (const p of pts) {
        const loss = p[4] || 0;
        if (loss <= 0) continue;
        const x = xOf(p[0]) - bw / 2;
        if (loss >= 99.5) {
          ctx.fillStyle = 'rgba(224,106,106,0.15)';
        } else {
          ctx.fillStyle = 'rgba(226,179,90,' + (0.06 + Math.min(1, loss / 100) * 0.16) + ')';
        }
        ctx.fillRect(x, T, Math.max(1, bw), ph);
      }
      ctx.fillStyle = 'rgba(127,179,255,0.32)';
      for (const p of pts) {
        if (p[3] > 0) {
          const ww = Math.max(1, bw * 0.45);
          const x = xOf(p[0]) - ww / 2;
          const ya = yOf(p[3]), yb = yOf(Math.max(p[2] || p[3], 1));
          ctx.fillRect(x, ya, ww, Math.max(1, yb - ya));
        }
      }
      ctx.strokeStyle = '#7fb3ff';
      ctx.lineWidth = 1.6;
      ctx.lineJoin = 'round';
      ctx.beginPath();
      let started = false, lastTs = null;
      for (const p of pts) {
        if (p[1] > 0) {
          const x = xOf(p[0]), y = yOf(p[1]);
          if (!started || (lastTs !== null && p[0] - lastTs > step * 3.5)) ctx.moveTo(x, y);
          else ctx.lineTo(x, y);
          started = true;
          lastTs = p[0];
        } else {
          started = false;
          lastTs = null;
        }
      }
      ctx.stroke();

      if (this.hover) {
        const hx = Math.round(xOf(this.hover[0])) + 0.5;
        ctx.strokeStyle = 'rgba(255,255,255,0.28)';
        ctx.lineWidth = 1;
        ctx.beginPath(); ctx.moveTo(hx, T); ctx.lineTo(hx, T + ph); ctx.stroke();
        if (this.hover[1] > 0) {
          ctx.fillStyle = '#cfe3ff';
          ctx.beginPath(); ctx.arc(hx, yOf(this.hover[1]), 3, 0, Math.PI * 2); ctx.fill();
        }
      }
    }
  }

  // ---- state / dom ----
  const state = {
    cards: new Map(),
    groups: new Map(),
    collapsed: new Set(JSON.parse(localStorage.getItem('pg_collapsed') || '[]')),
    inFlight: false,
    gen: 0,
    modalName: null,
    layoutSig: '',
    summarySig: '',
  };
  const groupEl = $('#groups');
  const summaryEl = $('#summary');
  const updatedEl = $('#updated');
  const connDot = $('#conn-dot');
  const modal = $('#modal');
  const modalTitle = $('#modal-title');
  const modalSub = $('#modal-sub');
  const modalStatsEl = $('#modal-stats');
  const modalChart = new SmokeChart($('#modal-canvas'), $('#modal-tip'));
  const tokenModal = $('#token-modal');
  const tokenInput = $('#token-input');
  const tokenMsg = $('#token-msg');

  function makeStat(parent, label) {
    const box = el('div', 'stat');
    box.appendChild(el('span', 'k', label));
    const v = el('b', 'v', '—');
    box.appendChild(v);
    parent.appendChild(box);
    return v;
  }
  const modalStats = {
    median: makeStat(modalStatsEl, '中位延迟'),
    loss: makeStat(modalStatsEl, '丢包'),
    min: makeStat(modalStatsEl, '最小'),
    max: makeStat(modalStatsEl, '最大'),
  };

  function stateOf(t) {
    if (t.error) return { cls: 'stale', text: '探测异常' };
    if (!t.last) return { cls: 'idle', text: '等待' };
    if (t.stale) return { cls: 'stale', text: '数据过期' };
    if (!t.recv) return { cls: 'down', text: '不通' };
    if (t.loss_pct > 0) return { cls: 'warn', text: '丢包 ' + fmtLoss(t.loss_pct) };
    return { cls: 'ok', text: '正常' };
  }

  function fillStats(vals, t) {
    const up = t.last && t.recv > 0;
    vals.median.textContent = up ? fmtUs(t.median_us) : '—';
    vals.loss.textContent = t.last ? fmtLoss(t.loss_pct) : '—';
    vals.min.textContent = up ? fmtUs(t.min_us) : '—';
    vals.max.textContent = up ? fmtUs(t.max_us) : '—';
  }

  function groupSection(name) {
    let g = state.groups.get(name);
    if (g) return g;
    const sec = el('section', 'group');
    const hd = el('button', 'group-hd');
    hd.type = 'button';
    const caret = el('span', 'caret', '▾');
    const title = el('h2', '', name);
    const count = el('span', 'count', '');
    hd.append(caret, title, count);
    const grid = el('div', 'grid');
    sec.append(hd, grid);
    if (state.collapsed.has(name)) sec.classList.add('collapsed');
    hd.addEventListener('click', () => {
      const collapsed = sec.classList.toggle('collapsed');
      if (collapsed) state.collapsed.add(name); else state.collapsed.delete(name);
      localStorage.setItem('pg_collapsed', JSON.stringify([...state.collapsed]));
      if (!collapsed) requestAnimationFrame(() => {
        for (const card of state.cards.values()) if (grid.contains(card.root)) card.chart.draw();
      });
    });
    g = { sec, grid, count };
    state.groups.set(name, g);
    groupEl.appendChild(sec);
    return g;
  }

  function cardFor(name) {
    let card = state.cards.get(name);
    if (card) return card;
    const root = el('article', 'card');
    const hd = el('div', 'card-hd');
    const tw = el('div', 'title-wrap');
    const nameEl = el('div', 'name', name);
    const metaEl = el('div', 'meta', '');
    tw.append(nameEl, metaEl);
    const badges = el('div', 'badges');
    const alertBadge = el('span', 'badge alert hidden', '告警');
    const stateBadge = el('span', 'badge idle', '等待');
    badges.append(alertBadge, stateBadge);
    hd.append(tw, badges);

    const stats = el('div', 'stats');
    const vals = {
      median: makeStat(stats, '中位'),
      loss: makeStat(stats, '丢包'),
      min: makeStat(stats, '最小'),
      max: makeStat(stats, '最大'),
    };
    const wrap = el('div', 'chart-wrap');
    const canvas = el('canvas');
    canvas.setAttribute('aria-label', name + ' 延迟历史图');
    const tip = el('div', 'tip hidden');
    wrap.append(canvas, tip);
    const ft = el('div', 'card-ft');
    const sentEl = el('span', '', '');
    const whenEl = el('span', '', '');
    ft.append(sentEl, whenEl);
    root.append(hd, stats, wrap, ft);

    const chart = new SmokeChart(canvas, tip);
    canvas.addEventListener('click', () => openModal(card));
    card = { name, root, metaEl, alertBadge, stateBadge, vals, chart, sentEl, whenEl, series: [], data: null };
    state.cards.set(name, card);
    return card;
  }

  function updateCard(card, t, series, seriesFailed) {
    card.data = t;
    const failed = seriesFailed || !Array.isArray(series);
    if (!failed) {
      card.series = series;
      card.chart.valueLabel = bucket === 'raw' ? '中位' : '均值';
      card.chart.setData(card.series, windowSec);
    }
    card.chartFailed = failed;
    card.root.classList.toggle('chart-failed', failed);
    card.metaEl.textContent = [t.probe ? t.probe.toUpperCase() : '', t.address || ''].filter(Boolean).join(' · ');
    const st = stateOf(t);
    card.stateBadge.className = 'badge ' + st.cls;
    card.stateBadge.textContent = st.text;
    card.stateBadge.title = t.error ? '探测异常：' + t.error : (t.stale ? '数据已过期' : '');
    card.alertBadge.classList.toggle('hidden', !t.alerting);
    if (t.alerting && t.alert_since) card.alertBadge.title = '自 ' + timeFull(t.alert_since) + ' 起告警';
    card.root.classList.toggle('alerting', !!t.alerting);
    fillStats(card.vals, t);
    card.sentEl.textContent = t.sent ? `本轮 ${t.recv}/${t.sent}` : '';
    const seen = t.last_complete || t.last;
    card.whenEl.textContent = failed ? '图表更新失败 · 保留上次数据' : (seen ? '更新于 ' + fmtAgo(seen) : '等待首次探测');
  }

  function openModal(card) {
    state.modalName = card.name;
    modalTitle.textContent = card.name;
    const t = card.data || {};
    modalSub.textContent = [t.group, t.probe ? t.probe.toUpperCase() : '', t.address || ''].filter(Boolean).join(' · ');
    fillStats(modalStats, t);
    modal.classList.remove('hidden');
    modalChart.valueLabel = bucket === 'raw' ? '中位' : '均值';
    requestAnimationFrame(() => modalChart.setData(card.series, windowSec));
  }
  function closeModal() {
    state.modalName = null;
    modal.classList.add('hidden');
  }
  $('#modal-close').addEventListener('click', closeModal);
  modal.addEventListener('click', (e) => { if (e.target === modal) closeModal(); });
  document.addEventListener('keydown', (e) => {
    if (e.key !== 'Escape') return;
    if (!modal.classList.contains('hidden')) closeModal();
    else if (!tokenModal.classList.contains('hidden')) tokenModal.classList.add('hidden');
  });

  // ---- token ----
  let tokenPrompted = false;
  function showTokenModal(invalid) {
    if (!tokenModal.classList.contains('hidden')) return;
    tokenPrompted = true;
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
    tokenPrompted = false;
    refresh();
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

  function renderSummary(targets) {
    let ok = 0, warn = 0, down = 0, stale = 0, idle = 0, alerting = 0;
    for (const t of targets) {
      const st = stateOf(t);
      if (st.cls === 'ok') ok++;
      else if (st.cls === 'warn') warn++;
      else if (st.cls === 'down') down++;
      else if (st.cls === 'stale') stale++;
      else idle++;
      if (t.alerting) alerting++;
    }
    const chips = [];
    const add = (cls, label, n) => {
      const c = el('span', 'chip ' + cls);
      c.append(document.createTextNode(label + ' '), el('b', '', String(n)));
      chips.push(c);
    };
    if (ok) add('ok', '正常', ok);
    if (warn) add('warn', '丢包', warn);
    if (down) add('down', '不通', down);
    if (stale) add('stale', '异常/过期', stale);
    if (idle) add('', '等待', idle);
    if (alerting) add('alert', '告警', alerting);
    const sig = [ok, warn, down, stale, idle, alerting].join(',');
    if (state.summarySig !== sig) {
      summaryEl.replaceChildren(...chips);
      state.summarySig = sig;
    }
  }

  // ---- refresh ----
  async function refresh() {
    if (state.inFlight) return;
    state.inFlight = true;
    const my = ++state.gen;
    try {
      const data = await api('/api/targets');
      if (my !== state.gen) return;
      renderSummary(data.targets);
      const seriesByName = new Map();
      const seriesFailed = new Set();
      if (data.targets.length) {
        const params = ['batch=1', 'bucket=' + encodeURIComponent(bucket)];
        for (const t of data.targets) params.push('name=' + encodeURIComponent(t.name));
        try {
          const resp = await api('/api/series?' + params.join('&'));
          if (my !== state.gen) return;
          const series = resp && resp.series ? resp.series : {};
          for (const t of data.targets) {
            const item = series[t.name];
            if (item && Array.isArray(item.points)) seriesByName.set(t.name, item.points);
            else seriesFailed.add(t.name);
          }
        } catch (e) {
          if (String(e.message) === '401') throw e;
          for (const t of data.targets) seriesFailed.add(t.name);
        }
      }
      if (my !== state.gen) return;

      const byGroup = new Map();
      for (const t of data.targets) {
        if (!byGroup.has(t.group)) byGroup.set(t.group, []);
        byGroup.get(t.group).push(t);
      }
      // Only touch the DOM structure when groups/targets/order actually change;
      // re-appending identical nodes every refresh makes scroll anchoring jump.
      const layoutSig = JSON.stringify([
        data.groups,
        data.targets.map((t) => [t.name, t.group]),
      ]);
      if (state.layoutSig !== layoutSig) {
        const aliveGroups = new Set();
        const aliveCards = new Set();
        for (const g of data.groups) {
          const list = byGroup.get(g) || [];
          const gs = groupSection(g);
          aliveGroups.add(g);
          gs.count.textContent = list.length + ' 个目标';
          groupEl.appendChild(gs.sec);
          for (const t of list) {
            const card = cardFor(t.name);
            aliveCards.add(t.name);
            gs.grid.appendChild(card.root);
          }
        }
        for (const [name, card] of state.cards) {
          if (!aliveCards.has(name)) { card.root.remove(); state.cards.delete(name); }
        }
        for (const [name, gs] of state.groups) {
          if (!aliveGroups.has(name)) { gs.sec.remove(); state.groups.delete(name); }
        }
        state.layoutSig = layoutSig;
      } else {
        for (const g of data.groups) {
          const gs = state.groups.get(g);
          if (gs) gs.count.textContent = (byGroup.get(g) || []).length + ' 个目标';
        }
      }
      data.targets.forEach((t) => {
        const card = cardFor(t.name);
        updateCard(card, t, seriesByName.get(t.name), seriesFailed.has(t.name));
        if (state.modalName === t.name) {
          modalSub.textContent = [t.group, t.probe ? t.probe.toUpperCase() : '', t.address || ''].filter(Boolean).join(' · ');
          fillStats(modalStats, t);
          modalChart.valueLabel = bucket === 'raw' ? '中位' : '均值';
          if (!modal.classList.contains('hidden')) modalChart.setData(card.series, windowSec);
        }
      });
      let emptyEl = document.getElementById('empty-state');
      if (!data.targets.length) {
        if (!emptyEl) {
          emptyEl = el('div', 'empty-state', '暂无监控目标，请在 LuCI 的 Targets 页面添加。');
          emptyEl.id = 'empty-state';
          groupEl.appendChild(emptyEl);
        }
      } else if (emptyEl) {
        emptyEl.remove();
      }
      if (seriesFailed.size) {
        connDot.className = 'conn-dot warn';
        updatedEl.textContent = '部分图表失败 · ' + clock();
      } else {
        connDot.className = 'conn-dot ok';
        updatedEl.textContent = '更新于 ' + clock();
      }
    } catch (e) {
      connDot.className = 'conn-dot err';
      if (String(e.message) !== '401') updatedEl.textContent = '更新失败 · ' + clock();
    } finally {
      if (my === state.gen) state.inFlight = false;
    }
  }

  rangeBtns.forEach((b) => {
    b.addEventListener('click', () => {
      bucket = b.dataset.bucket;
      windowSec = +b.dataset.window;
      localStorage.setItem('pg_bucket', bucket);
      localStorage.setItem('pg_window', String(windowSec));
      applyRangeUI();
      state.inFlight = false;
      refresh();
    });
  });
  $('#refresh').addEventListener('click', () => { state.inFlight = false; refresh(); });
  document.addEventListener('visibilitychange', () => { if (!document.hidden) refresh(); });
  setInterval(() => { if (!document.hidden) refresh(); }, 10000);
  window.addEventListener('resize', () => {
    for (const card of state.cards.values()) card.chart.draw();
    if (state.modalName) modalChart.draw();
  });

  refresh();
})();
