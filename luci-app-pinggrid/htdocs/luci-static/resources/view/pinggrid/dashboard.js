// SPDX-License-Identifier: MIT
'use strict';
'require view';

// Only these local-storage keys cross the sandbox boundary.
const PREF_PREFIX = 'luci.pinggrid.';
const PREF_KEYS = ['pg_bucket', 'pg_window', 'pg_collapsed'];
const FRAME_CSP = "default-src 'none'; script-src 'unsafe-inline' data:; style-src 'unsafe-inline' data:; img-src data: blob:; font-src data:; base-uri 'none'; form-action 'none'";

async function bridge(body) {
	const res = await fetch(L.url('admin', 'services', 'pinggrid', 'proxy'), {
		method: 'POST',
		mode: 'same-origin',
		credentials: 'same-origin',
		headers: { 'Content-Type': 'application/json' },
		body: JSON.stringify(Object.assign({}, body, { token: L.env.token })),
		redirect: 'error',
		cache: 'no-store'
	});
	let data = null;
	try { data = await res.json(); } catch {}
	if (!res.ok) {
		const err = new Error(data?.error || ('HTTP ' + res.status));
		err.code = data?.code;
		err.status = res.status;
		throw err;
	}
	return data;
}

function displayPrefs() {
	const pairs = [];
	try {
		for (const key of PREF_KEYS) {
			const value = localStorage.getItem(PREF_PREFIX + key);
			if (typeof value === 'string' && value.length <= 512) pairs.push([key, value]);
		}
	} catch {}
	return pairs;
}

// Runs inside an opaque-origin sandboxed iframe: no LuCI globals or cookies.
function bootstrap(initial) {
	const pipe = new MessageChannel(), pending = new Map(), prefs = new Map(initial);
	let seq = 0;
	Object.defineProperty(window, 'localStorage', {
		value: {
			getItem: k => prefs.get(k) ?? null,
			setItem: (k, v) => { prefs.set(k, String(v)); pipe.port1.postMessage({ pref: k, value: String(v) }); },
			removeItem: k => { prefs.delete(k); pipe.port1.postMessage({ pref: k, value: null }); }
		}
	});
	pipe.port1.onmessage = ({ data }) => {
		const p = pending.get(data.id);
		if (!p) return;
		pending.delete(data.id);
		if (data.error) return p.reject(new Error(data.error));
		p.resolve(new Response(data.body ?? null, {
			status: data.status,
			headers: { 'Content-Type': 'application/json' }
		}));
	};
	window.fetch = (url, opts) => new Promise((resolve, reject) => {
		const u = String(url);
		if (!u.startsWith('/api/') || (opts && opts.method && opts.method !== 'GET'))
			return reject(new Error('Only pinggrid API requests are supported'));
		const id = ++seq;
		pending.set(id, { resolve, reject });
		pipe.port1.postMessage({ id, path: u });
	});
	parent.postMessage('pinggrid-ready', '*', [pipe.port2]);
}

function buildSrcdoc({ html, js, css }, prefs) {
	if (!html || !js || !css)
		throw new Error('pinggrid-ui assets are not available');
	const prefsJson = JSON.stringify(prefs).replace(/</g, '\\u003c');
	const inject = `<head><meta http-equiv="Content-Security-Policy" content="${FRAME_CSP}">` +
		`<script>(${bootstrap.toString()})(${prefsJson});</script>`;
	return html
		.replace('<head>', inject)
		.replaceAll('./app.js', 'data:text/javascript;base64,' + js)
		.replaceAll('./style.css', 'data:text/css;base64,' + css);
}

function attachFrameBridge(frame, onError) {
	function onReady(ev) {
		if (ev.source !== frame.contentWindow || ev.origin !== 'null' ||
		    ev.data !== 'pinggrid-ready' || !ev.ports[0])
			return;
		window.removeEventListener('message', onReady);

		const port = ev.ports[0];
		port.onmessage = async ({ data }) => {
			if (data && typeof data.pref === 'string') {
				if (PREF_KEYS.includes(data.pref) && (data.value === null || (typeof data.value === 'string' && data.value.length <= 512))) {
					try {
						if (data.value === null) localStorage.removeItem(PREF_PREFIX + data.pref);
						else localStorage.setItem(PREF_PREFIX + data.pref, data.value);
					} catch {}
				}
				return;
			}
			if (!Number.isSafeInteger(data?.id) || typeof data.path !== 'string')
				return;
			if (!/^\/api\/(targets|series)(\?[A-Za-z0-9_=&.%~+*'()!-]*)?$/.test(data.path)) {
				port.postMessage({ id: data.id, error: 'Invalid API path' });
				return;
			}
			try {
				const result = await bridge({ path: data.path });
				port.postMessage({ id: data.id, status: result.status, body: result.body });
			} catch (err) {
				onError(err);
				port.postMessage({ id: data.id, error: err.message });
			}
		};
	}
	window.addEventListener('message', onReady);
}

function fitFrame(frame) {
	const top = frame.getBoundingClientRect().top;
	if (top > 0)
		frame.style.height = Math.max(480, Math.floor(window.innerHeight - top - 24)) + 'px';
}

return view.extend({
	handleSave: null,
	handleSaveApply: null,
	handleReset: null,

	render() {
		const box = E('div', {}, [_('Loading pinggrid…')]);
		const frame = E('iframe', {
			title: 'pinggrid',
			sandbox: 'allow-scripts allow-modals',
			referrerpolicy: 'no-referrer',
			style: 'width:100%;height:76vh;min-height:480px;border:0;display:block'
		});
		const warnText = E('span');
		const warn = E('div', {
			'class': 'alert-message warning',
			style: 'display:none;align-items:center;justify-content:space-between;gap:.75em'
		}, [
			warnText,
			E('button', {
				type: 'button',
				'class': 'btn cbi-button cbi-button-neutral',
				style: 'padding:0 .6em;line-height:1.6',
				'aria-label': _('Dismiss'),
				click: () => { warn.style.display = 'none'; }
			}, ['×'])
		]);

		function showWarn(text) {
			if (!text) return;
			warnText.textContent = text;
			warn.style.display = 'flex';
		}

		bridge({ assets: true }).then((assets) => {
			frame.srcdoc = buildSrcdoc(assets, displayPrefs());
			attachFrameBridge(frame, (err) => showWarn(err.message || String(err)));
			box.replaceChildren(frame);
			fitFrame(frame);
			window.addEventListener('resize', () => fitFrame(frame));
		}).catch((err) => {
			box.replaceChildren();
			showWarn(err.message || String(err));
		});

		return E('div', {}, [warn, box]);
	}
});
