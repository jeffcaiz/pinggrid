// SPDX-License-Identifier: MIT
'use strict';

import { readfile } from 'fs';
import * as net from 'socket';

const ASSETS_ROOT = '/usr/share/pinggrid/ui/';
const CONFIG_PATH = '/etc/pinggrid/config.toml';
const MAX_REQUEST_BYTES = 64 * 1024;
const MAX_RESPONSE_BYTES = 8 * 1024 * 1024;
const DEFAULT_PORT = 8099;

const ERROR_MAP = {
	assets:   [503, 'Service Unavailable', 'PingGrid UI is not installed'],
	connect:  [503, 'Service Unavailable', 'Cannot connect to local PingGrid daemon'],
	timeout:  [504, 'Gateway Timeout', 'PingGrid API request timed out'],
	size:     [413, 'Payload Too Large', 'Response exceeds size limit'],
	invalid:  [400, 'Bad Request', 'Invalid request'],
	send:     [502, 'Bad Gateway', 'Could not send request to PingGrid daemon'],
	response: [502, 'Bad Gateway', 'Invalid response from PingGrid daemon']
};

function daemonConfig() {
	let port = DEFAULT_PORT, token = '';
	let text = '';
	try { text = readfile(CONFIG_PATH) || ''; } catch (e) {}
	let lines = split(text, '\n');
	for (let i = 0; i < length(lines); i++) {
		let line = lines[i];
		let m = match(line, /^\s*listen\s*=\s*"([^"]*)"/);
		if (m) {
			let pm = match(m[1], /:([0-9]+)\s*$/);
			if (pm && +pm[1] > 0 && +pm[1] < 65536)
				port = +pm[1];
		}
		let tm = match(line, /^\s*token\s*=\s*"([^"]*)"/);
		if (tm && match(tm[1], /^[\x21-\x7e]*$/))
			token = tm[1];
	}
	return { port, token };
}

function proxy(path) {
	if (type(path) != 'string' || length(path) > 2048 ||
	    !match(path, /^\/api\/(targets|series|status)(\?[A-Za-z0-9_=&.%~+*'()!-]*)?$/))
		die('invalid');

	let cfg = daemonConfig();
	let s = net.connect('127.0.0.1', cfg.port, {}, 1500);
	if (!s) die('connect');
	s.setopt(net.SOL_SOCKET, net.SO_RCVTIMEO, { sec: 15 });
	s.setopt(net.SOL_SOCKET, net.SO_SNDTIMEO, { sec: 5 });

	let msg = 'GET ' + path + ' HTTP/1.0\r\n' +
		'Host: 127.0.0.1:' + cfg.port + '\r\n' +
		'Connection: close\r\n';
	if (length(cfg.token))
		msg += 'Authorization: Bearer ' + cfg.token + '\r\n';
	msg += '\r\n';

	for (let i = 0; i < length(msg); ) {
		let n = s.send(substr(msg, i));
		if (!n || n < 0) { s.close(); die('send'); }
		i += n;
	}

	let chunks = [], size = 0;
	while (true) {
		let data = s.recv(16384);
		if (data == null) { s.close(); die('timeout'); }
		if (!length(data)) break;
		size += length(data);
		if (size > MAX_RESPONSE_BYTES) { s.close(); die('size'); }
		push(chunks, data);
	}
	s.close();

	let raw = join('', chunks);
	let end = index(raw, '\r\n\r\n');
	if (end < 0) die('response');
	let headers = substr(raw, 0, end);
	let m = match(headers, /^HTTP\/1\.[01] ([0-9]{3})/);
	if (!m) die('response');
	return { status: +m[1], body: substr(raw, end + 4) };
}

function readEnvelope() {
	let chunks = [], total = 0;
	http.setfilehandler((meta, data, eof) => {
		if (eof) return;
		total += length(data);
		if (total > MAX_REQUEST_BYTES) die('size');
		push(chunks, data);
	});
	return json(http.content() || join('', chunks));
}

function sendError(err) {
	let raw = (err && err.message != null) ? ('' + err.message) : ('' + err);
	let code = match(raw, /^([a-z]+)/)?.[1] || 'backend';
	let entry = ERROR_MAP[code] || [502, 'Bad Gateway', 'PingGrid API request failed'];
	http.status(entry[0], entry[1]);
	http.write_json({ code, error: entry[2] });
}

return {
	request: function() {
		http.header('Cache-Control', 'no-store');
		http.prepare_content('application/json');

		let permissions = ctx.authacl?.['access-group']?.['luci-app-pinggrid'];
		let authorized = ctx.authsession && ctx.authtoken && permissions != null && ('write' in permissions);
		if (!authorized || http.getenv('REQUEST_METHOD') != 'POST' ||
		    !match(http.getenv('CONTENT_TYPE') || '', /^application\/json(;|$)/)) {
			http.status(403, 'Forbidden');
			return;
		}

		try {
			let envelope = readEnvelope();
			if (envelope?.token !== ctx.authtoken) {
				http.status(403, 'Forbidden');
				return;
			}
			if (envelope?.assets === true) {
				if (envelope.page != null && envelope.page != 'status') die('invalid');
				let status = envelope.page === 'status';
				let html = readfile(ASSETS_ROOT + (status ? 'status.html' : 'index.html'));
				let js = readfile(ASSETS_ROOT + (status ? 'status.js' : 'app.js'));
				let css = readfile(ASSETS_ROOT + 'style.css');
				if (html == null || js == null || css == null) die('assets');
				http.write_json({ html, js: b64enc(js), css: b64enc(css) });
				return;
			}
			if (type(envelope?.path) == 'string') {
				http.write_json(proxy(envelope.path));
				return;
			}
			die('invalid');
		} catch (e) {
			sendError(e);
		}
	}
};
