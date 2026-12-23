'use strict';
'require view';
'require form';
'require uci';

const DUR_RE = /^([0-9]+(\.[0-9]+)?)(ms|s|m|h|d)?$/;
const NUM_RE = /^[0-9]+(\.[0-9]+)?$/;
const INT_RE = /^[0-9]+$/;
const BAD_CHARS = /[\s\x00-\x1f\x7f]/;

function optional(fn) {
	return function(sid, value) {
		if (value == null || String(value) === '')
			return true;
		return fn(sid, String(value));
	};
}

function number(min, max, integer) {
	return optional(function(sid, value) {
		if (!(integer ? INT_RE : NUM_RE).test(value))
			return _('Must be a number');
		const n = +value;
		if ((min != null && n < min) || (max != null && n > max))
			return _('Out of range');
		return true;
	});
}

const valid = {
	duration: optional(function(sid, value) {
		return DUR_RE.test(value) ? true : _('Invalid duration (e.g. 20s, 500ms, 5m)');
	}),
	positiveDuration: optional(function(sid, value) {
		if (!DUR_RE.test(value))
			return _('Invalid duration (e.g. 20s, 500ms, 5m)');
		return (+value > 0) ? true : _('Must be greater than 0');
	}),
	noSpace: optional(function(sid, value) {
		return (BAD_CHARS.test(value) || value.length > 256) ? _('Must not contain whitespace/control characters') : true;
	}),
};

return view.extend({
	load() {
		return uci.load('pinggrid');
	},

	render() {
		let s, o;
		const m = new form.Map('pinggrid', _('PingGrid - Settings'),
			_('PingGrid daemon, HTTP, probe default and storage settings. Saved to /etc/config/pinggrid; the service regenerates /etc/pinggrid/config.toml and restarts when changes are applied.'));

		s = m.section(form.NamedSection, 'main', 'pinggrid', _('General'));
		s.addremove = false;
		o = s.option(form.Value, 'listen', _('Listen address'), _('Keep on loopback unless a reverse proxy fronts the API.'));
		o.placeholder = '127.0.0.1:8099';
		o.rmempty = true;
		o.validate = valid.noSpace;
		o = s.option(form.Value, 'token', _('API token'), _('Optional bearer token for direct API access; the LuCI proxy reads it automatically.'));
		o.password = true;
		o.rmempty = true;
		o.validate = valid.noSpace;
		o = s.option(form.Value, 'ca_file', _('CA bundle'), _('Default /etc/ssl/certs/ca-certificates.crt'));
		o.rmempty = true;
		o.validate = valid.noSpace;
		o = s.option(form.Value, 'ui_dir', _('Static UI directory'), _('Default /usr/share/pinggrid/ui'));
		o.rmempty = true;
		o.validate = valid.noSpace;

		s = m.section(form.NamedSection, 'defaults', 'probe', _('Probe defaults'));
		s.addremove = false;
		o = s.option(form.Value, 'interval', _('Interval'));
		o.placeholder = '20s';
		o.rmempty = true;
		o.validate = valid.duration;
		o = s.option(form.Value, 'count', _('Probes per cycle'));
		o.placeholder = '20';
		o.rmempty = true;
		o.validate = number(1, 65535, true);
		o = s.option(form.Value, 'timeout', _('Probe timeout'));
		o.placeholder = '2s';
		o.rmempty = true;
		o.validate = valid.duration;
		o = s.option(form.Value, 'min_gap', _('Minimum spacing'));
		o.placeholder = '20ms';
		o.rmempty = true;
		o.validate = valid.duration;

		s = m.section(form.NamedSection, 'storage', 'storage', _('Storage'));
		s.addremove = false;
		o = s.option(form.Value, 'dir', _('Data directory'), _('Leave empty for memory-only operation.'));
		o.placeholder = '/mnt/data/pinggrid';
		o.rmempty = true;
		o.validate = valid.noSpace;
		o = s.option(form.Value, 'flush_interval', _('Flush interval'));
		o.placeholder = '1m';
		o.rmempty = true;
		o.validate = valid.positiveDuration;
		o = s.option(form.Flag, 'fsync', _('fsync on flush'));
		o.default = true;
		o.rmempty = false;
		o = s.option(form.Value, 'raw_retention', _('Raw retention'));
		o.placeholder = '6h';
		o.rmempty = true;
		o.validate = valid.duration;
		o = s.option(form.Value, 'r5m_retention', _('5m rollup retention'));
		o.placeholder = '7d';
		o.rmempty = true;
		o.validate = valid.duration;
		o = s.option(form.Value, 'r1h_retention', _('1h rollup retention'));
		o.placeholder = '90d';
		o.rmempty = true;
		o.validate = valid.duration;

		return m.render();
	}
});
