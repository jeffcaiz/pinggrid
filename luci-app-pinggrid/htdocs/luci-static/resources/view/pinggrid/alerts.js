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
	address: function(sid, value) {
		if (value == null || String(value).trim() === '')
			return _('Required');
		value = String(value);
		if (value.length > 1024 || BAD_CHARS.test(value))
			return _('Address contains whitespace/control characters or is too long');
		return true;
	},
	name: function(sid, value) {
		if (value == null || String(value).trim() === '')
			return _('Required');
		value = String(value);
		if (value.length > 128 || /[\x00-\x1f\x7f]/.test(value))
			return _('Invalid target name');
		return true;
	},
	webhook: optional(function(sid, value) {
		if (BAD_CHARS.test(value) || !/^https?:\/\/\S+$/.test(value))
			return _('Must be an http:// or https:// URL without whitespace');
		return true;
	}),
	doh: optional(function(sid, value) {
		if (BAD_CHARS.test(value) || !/^https:\/\/\S+$/.test(value))
			return _('Must be an https:// URL without whitespace');
		return true;
	}),
};

return view.extend({
	load() {
		return uci.load('pinggrid');
	},

	render() {
		let s, o;
		const m = new form.Map('pinggrid', _('PingGrid - Alerts'),
			_('PingGrid global alert defaults. Per-target overrides are edited in Targets.'));

		s = m.section(form.NamedSection, 'global', 'alert', _('Alert defaults'));
		s.addremove = false;
		o = s.option(form.Value, 'webhook', _('Webhook URL'), _('JSON POST endpoint; certificates are always verified.'));
		o.placeholder = 'https://hooks.example.com/notify';
		o.rmempty = true;
		o.validate = valid.webhook;
		o = s.option(form.Value, 'timeout', _('Webhook timeout'));
		o.placeholder = '5s';
		o.rmempty = true;
		o.validate = valid.positiveDuration;
		o = s.option(form.Value, 'loss_pct', _('Loss threshold (%)'));
		o.rmempty = true;
		o.validate = number(0, 100, false);
		o = s.option(form.Value, 'median_ms', _('Latency threshold (ms)'));
		o.rmempty = true;
		o.validate = number(0, null, false);
		o = s.option(form.Value, 'for_cycles', _('Cycles to fire'));
		o.placeholder = '3';
		o.rmempty = true;
		o.validate = number(1, null, true);
		o = s.option(form.Value, 'recover_cycles', _('Cycles to resolve'));
		o.placeholder = '3';
		o.rmempty = true;
		o.validate = number(1, null, true);
		o = s.option(form.Value, 'egress_device', _('Webhook egress device'));
		o.rmempty = true;
		o.validate = valid.noSpace;
		o = s.option(form.Value, 'egress_mark', _('Webhook fwmark'));
		o.rmempty = true;
		o.validate = number(0, 4294967295, true);
		o = s.option(form.Value, 'egress_dscp', _('Webhook DSCP'));
		o.rmempty = true;
		o.validate = number(0, 63, true);
		o = s.option(form.Value, 'egress_tos', _('Webhook TOS'));
		o.rmempty = true;
		o.validate = number(0, 255, true);
		o = s.option(form.Value, 'egress_source', _('Webhook source IP'));
		o.rmempty = true;
		o.datatype = 'or(ipaddr,ip6addr)';

		return m.render();
	}
});
