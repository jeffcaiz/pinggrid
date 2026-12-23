(() => {
  const token = new URLSearchParams(location.search).get('token') || localStorage.getItem('token') || '';
  if (token) localStorage.setItem('token', token);
  const headers = token ? { Authorization: 'Bearer ' + token } : {};
  let bucket = 'raw';
  let windowSec = 7200;

  const fmtUs = (us) => us >= 1e6 ? (us / 1e6).toFixed(2) + ' s' : us >= 1e3 ? (us / 1e3).toFixed(1) + ' ms' : us + ' µs';
  const fmtAgo = (ts) => {
    const d = Math.max(0, Math.floor(Date.now() / 1000 - ts));
    return d < 60 ? d + ' s ago' : d < 3600 ? Math.floor(d / 60) + ' min ago' : Math.floor(d / 3600) + ' h ago';
  };

  async function api(path) {
    const r = await fetch(path, { headers });
    if (r.status === 401) { document.body.innerHTML = '<p class="err">需要令牌：在地址后加 ?token=…</p>'; throw new Error('401'); }
    return r.json();
  }

  function draw(canvas, points) {
    const dpr = window.devicePixelRatio || 1;
    const w = canvas.clientWidth, h = canvas.clientHeight;
    if (canvas.width !== w * dpr || canvas.height !== h * dpr) { canvas.width = w * dpr; canvas.height = h * dpr; }
    const ctx = canvas.getContext('2d');
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);
    if (!points.length) { ctx.fillStyle = '#666'; ctx.fillText('暂无数据', 10, 20); return; }
    const now = Math.floor(Date.now() / 1000);
    const t0 = now - windowSec, t1 = now;
    const lo = 100, hi = 2e6;
    const x = (ts) => (ts - t0) / (t1 - t0) * w;
    const y = (us) => h - (Math.log(Math.min(hi, Math.max(lo, us))) - Math.log(lo)) / (Math.log(hi) - Math.log(lo)) * h;
    const bw = Math.max(1, w / windowSec * ((points[1] ? points[1][0] - points[0][0] : 20)));
    for (const p of points) {
      const loss = p[4];
      if (loss >= 100) { ctx.fillStyle = '#3a3a3a'; ctx.fillRect(x(p[0]), 0, bw, h); }
      else if (loss > 0) { ctx.fillStyle = 'rgba(220,90,60,' + (0.25 + loss / 150) + ')'; ctx.fillRect(x(p[0]), 0, bw, h); }
    }
    ctx.fillStyle = 'rgba(80,150,255,0.25)';
    for (const p of points) {
      if (p[3] > 0) {
        const y0 = y(p[3]), y1 = y(Math.max(p[2], 1));
        ctx.fillRect(x(p[0]), y0, bw, Math.max(1, y1 - y0));
      }
    }
    ctx.strokeStyle = '#7fb3ff';
    ctx.lineWidth = 1.5;
    ctx.beginPath();
    let started = false;
    for (const p of points) {
      if (p[1] > 0) {
        if (!started) { ctx.moveTo(x(p[0]), y(p[1])); started = true; } else ctx.lineTo(x(p[0]), y(p[1]));
      } else started = false;
    }
    ctx.stroke();
    ctx.fillStyle = '#aaa';
    ctx.font = '11px sans-serif';
    for (const us of [1e3, 1e4, 1e5, 1e6]) {
      const yy = y(us);
      ctx.fillText(fmtUs(us), 3, yy - 2);
      ctx.strokeStyle = 'rgba(255,255,255,0.06)';
      ctx.beginPath(); ctx.moveTo(0, yy); ctx.lineTo(w, yy); ctx.stroke();
    }
  }

  async function refresh() {
    const data = await api('/api/targets');
    const groups = document.getElementById('groups');
    const byName = new Map(data.targets.map((t) => [t.name, t]));
    const seen = new Set();
    for (const g of data.groups) {
      let sec = document.getElementById('g:' + g);
      if (!sec) {
        sec = document.createElement('section');
        sec.id = 'g:' + g;
        sec.innerHTML = '<h2>' + g + '</h2>';
        groups.appendChild(sec);
      }
      for (const t of data.targets.filter((t) => t.group === g)) {
        seen.add(t.name);
        let card = document.getElementById('t:' + t.name);
        if (!card) {
          card = document.createElement('div');
          card.className = 'card';
          card.id = 't:' + t.name;
          card.innerHTML = '<div class="hd"><span class="nm">' + t.name + '</span><span class="st"></span></div><canvas></canvas>';
          sec.appendChild(card);
        }
        const st = card.querySelector('.st');
        const up = t.recv > 0;
        st.textContent = up ? fmtUs(t.median_us) + ' · 丢包 ' + t.loss_pct.toFixed(0) + '% · ' + fmtAgo(t.last) : '不通 · ' + fmtAgo(t.last);
        st.className = 'st ' + (up ? (t.loss_pct > 0 ? 'warn' : 'ok') : 'down');
        const series = await api('/api/series?name=' + encodeURIComponent(t.name) + '&bucket=' + bucket);
        draw(card.querySelector('canvas'), series.points);
      }
    }
    for (const el of document.querySelectorAll('.card')) {
      if (!seen.has(el.id.slice(2))) el.remove();
    }
  }

  document.getElementById('ranges').addEventListener('click', (e) => {
    const b = e.target.closest('button');
    if (!b) return;
    bucket = b.dataset.bucket;
    windowSec = +b.dataset.window;
    document.querySelectorAll('#ranges button').forEach((x) => x.classList.toggle('on', x === b));
    refresh().catch(() => {});
  });

  refresh().catch(() => {});
  setInterval(() => refresh().catch(() => {}), 10000);
})();
