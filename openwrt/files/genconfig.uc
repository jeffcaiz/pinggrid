#!/usr/bin/env ucode
'use strict';

import * as uci from 'uci';

const CONF = 'pinggrid';
const c = uci.cursor();

function q(v) {
	return sprintf('%J', v);
}

function opt(out, key, v) {
	if (v != null && v != '')
		push(out, sprintf('%s = %s', key, q(v)));
}

function num(v, name, min, max, integer) {
	if (v == null || v === '')
		return null;
	v = '' + v;
	let re = integer ? /^[0-9]+$/ : /^[0-9]+(\.[0-9]+)?$/;
	if (!match(v, re))
		die(sprintf('invalid %s: %s', name, v));
	let n = +v;
	if ((min != null && n < min) || (max != null && n > max))
		die(sprintf('%s out of range: %s', name, v));
	return v;
}

function flag(v, def) {
	if (v == null || v === '')
		return def;
	return (v == '1' || v == 'true' || v == 'on' || v == 'yes');
}

function emit(out, header, lines) {
	if (!length(lines))
		return;
	if (length(out))
		push(out, '');
	push(out, header);
	for (let i = 0; i < length(lines); i++)
		push(out, lines[i]);
}

function egressLines(sec, prefix, name) {
	let out = [];
	opt(out, 'device', c.get(CONF, sec, prefix + 'device'));
	let mark = num(c.get(CONF, sec, prefix + 'mark'), name + '.mark', 0, 4294967295, true);
	if (mark != null) push(out, 'mark = ' + mark);
	let dscp = num(c.get(CONF, sec, prefix + 'dscp'), name + '.dscp', 0, 63, true);
	if (dscp != null) push(out, 'dscp = ' + dscp);
	let tos = num(c.get(CONF, sec, prefix + 'tos'), name + '.tos', 0, 255, true);
	if (tos != null) push(out, 'tos = ' + tos);
	opt(out, 'source', c.get(CONF, sec, prefix + 'source'));
	return out;
}

const main = c.get_first(CONF, 'pinggrid');
if (!main)
	die('missing config pinggrid section');

let out = [];
opt(out, 'listen', c.get(CONF, main, 'listen'));
opt(out, 'token', c.get(CONF, main, 'token'));
opt(out, 'ca_file', c.get(CONF, main, 'ca_file'));
opt(out, 'ui_dir', c.get(CONF, main, 'ui_dir'));

const probe = c.get_first(CONF, 'probe');
if (probe) {
	let po = [];
	opt(po, 'interval', c.get(CONF, probe, 'interval'));
	let count = num(c.get(CONF, probe, 'count'), 'probe.count', 1, 65535, true);
	if (count != null) push(po, 'count = ' + count);
	opt(po, 'timeout', c.get(CONF, probe, 'timeout'));
	opt(po, 'min_gap', c.get(CONF, probe, 'min_gap'));
	emit(out, '[probe]', po);
}

const storage = c.get_first(CONF, 'storage');
if (storage) {
	let so = [];
	opt(so, 'dir', c.get(CONF, storage, 'dir'));
	opt(so, 'flush_interval', c.get(CONF, storage, 'flush_interval'));
	let fsync = c.get(CONF, storage, 'fsync');
	if (fsync != null && fsync !== '')
		push(so, 'fsync = ' + (flag(fsync, true) ? 'true' : 'false'));
	opt(so, 'raw_retention', c.get(CONF, storage, 'raw_retention'));
	opt(so, 'r5m_retention', c.get(CONF, storage, 'r5m_retention'));
	opt(so, 'r1h_retention', c.get(CONF, storage, 'r1h_retention'));
	emit(out, '[storage]', so);
}

const alert = c.get_first(CONF, 'alert');
if (alert) {
	let ao = [];
	opt(ao, 'webhook', c.get(CONF, alert, 'webhook'));
	opt(ao, 'timeout', c.get(CONF, alert, 'timeout'));
	let loss = num(c.get(CONF, alert, 'loss_pct'), 'alert.loss_pct', 0, 100, false);
	if (loss != null) push(ao, 'loss_pct = ' + loss);
	let med = num(c.get(CONF, alert, 'median_ms'), 'alert.median_ms', 0, null, false);
	if (med != null) push(ao, 'median_ms = ' + med);
	let fc = num(c.get(CONF, alert, 'for_cycles'), 'alert.for_cycles', 1, null, true);
	if (fc != null) push(ao, 'for_cycles = ' + fc);
	let rc = num(c.get(CONF, alert, 'recover_cycles'), 'alert.recover_cycles', 1, null, true);
	if (rc != null) push(ao, 'recover_cycles = ' + rc);
	let eg = egressLines(alert, 'egress_', 'alert.egress');
	emit(out, '[alert]', ao);
	emit(out, '[alert.egress]', eg);
}

c.foreach(CONF, 'target', (s) => {
	let sid = s['.name'];
	let name = c.get(CONF, sid, 'name');
	let address = c.get(CONF, sid, 'address');
	if (!name || !address)
		die(sprintf('target %s: name and address are required', sid));
	let probe = c.get(CONF, sid, 'probe') || 'icmp';
	if (probe != 'icmp' && probe != 'tcp' && probe != 'http')
		die(sprintf('target %s: invalid probe %s', name, probe));

	let tl = [];
	push(tl, 'name = ' + q(name));
	opt(tl, 'group', c.get(CONF, sid, 'group'));
	push(tl, 'address = ' + q(address));
	push(tl, 'probe = ' + q(probe));
	opt(tl, 'interval', c.get(CONF, sid, 'interval'));
	let count = num(c.get(CONF, sid, 'count'), name + '.count', 1, 65535, true);
	if (count != null) push(tl, 'count = ' + count);
	opt(tl, 'timeout', c.get(CONF, sid, 'timeout'));
	opt(tl, 'min_gap', c.get(CONF, sid, 'min_gap'));
	let insecure = c.get(CONF, sid, 'insecure');
	if (insecure != null && insecure !== '' && flag(insecure, false))
		push(tl, 'insecure = true');
	opt(tl, 'ip', c.get(CONF, sid, 'ip'));
	opt(tl, 'doh', c.get(CONF, sid, 'doh'));
	if (probe == 'http') {
		opt(tl, 'method', c.get(CONF, sid, 'method'));
		opt(tl, 'expect_status', c.get(CONF, sid, 'expect_status'));
		let fr = c.get(CONF, sid, 'follow_redirects');
		if (fr != null && fr !== '' && flag(fr, false))
			push(tl, 'follow_redirects = true');
		opt(tl, 'user_agent', c.get(CONF, sid, 'user_agent'));
	}

	if (length(out))
		push(out, '');
	push(out, '[[target]]');
	for (let i = 0; i < length(tl); i++)
		push(out, tl[i]);

	let eg = egressLines(sid, 'egress_', name + '.egress');
	if (length(eg)) {
		push(out, '[target.egress]');
		for (let i = 0; i < length(eg); i++)
			push(out, eg[i]);
	}

	if (probe == 'http') {
		let hs = c.get(CONF, sid, 'header');
		let hlines = [];
		if (type(hs) == 'array')
			hlines = hs;
		else if (hs != null && hs !== '')
			hlines = split(hs, '\n');
		let hb = [];
		for (let i = 0; i < length(hlines); i++) {
			let line = trim('' + hlines[i]);
			if (!length(line))
				continue;
			let pos = index(line, ':');
			if (pos <= 0)
				die(sprintf('target %s: invalid HTTP header %s', name, line));
			let k = trim(substr(line, 0, pos));
			let v = trim(substr(line, pos + 1));
			if (!length(k))
				die(sprintf('target %s: invalid HTTP header %s', name, line));
			push(hb, q(k) + ' = ' + q(v));
		}
		if (length(hb)) {
			push(out, '[target.headers]');
			for (let i = 0; i < length(hb); i++)
				push(out, hb[i]);
		}
	}

	let ab = [];
	let enabled = c.get(CONF, sid, 'alert_enabled');
	if (enabled === '0' || enabled === 'false' || enabled === 'off' || enabled === 'no')
		push(ab, 'enabled = false');
	let aloss = num(c.get(CONF, sid, 'alert_loss_pct'), name + '.alert_loss_pct', 0, 100, false);
	if (aloss != null) push(ab, 'loss_pct = ' + aloss);
	let amed = num(c.get(CONF, sid, 'alert_median_ms'), name + '.alert_median_ms', 0, null, false);
	if (amed != null) push(ab, 'median_ms = ' + amed);
	let afc = num(c.get(CONF, sid, 'alert_for_cycles'), name + '.alert_for_cycles', 1, null, true);
	if (afc != null) push(ab, 'for_cycles = ' + afc);
	let arc = num(c.get(CONF, sid, 'alert_recover_cycles'), name + '.alert_recover_cycles', 1, null, true);
	if (arc != null) push(ab, 'recover_cycles = ' + arc);
	if (length(ab)) {
		push(out, '[target.alert]');
		for (let i = 0; i < length(ab); i++)
			push(out, ab[i]);
	}
});

if (!length(out))
	die('empty configuration');
print(join('\n', out), '\n');
