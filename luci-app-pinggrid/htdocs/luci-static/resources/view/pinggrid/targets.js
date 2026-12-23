'use strict';
'require view';
'require form';
'require uci';
'require dom';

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
	group: function(sid, value) {
		if (value == null || String(value).trim() === '')
			return _('Required');
		value = String(value);
		if (value.length > 64 || /[\x00-\x1f\x7f]/.test(value))
			return _('Invalid group name');
		return true;
	},
};

function addTargetSection(m, groupName) {
	const s = m.section(form.GridSection, 'target', _('Group: %s').format(groupName));
	let o;
	s.addremove = true;
	s.anonymous = true;
	s.sortable = true;
	s.cloneable = true;
	s.nodescriptions = true;
	s.filter = function(section_id) {
		return (uci.get('pinggrid', section_id, 'group') || 'default') === groupName;
	};
	s.handleAdd = function(ev, name) {
		const sid = this.map.data.add(this.map.config, 'target', name);
		if (groupName !== 'default')
			this.map.data.set(this.map.config, sid, 'group', groupName);
		const mapNode = this.getPreviousModalMap ? this.getPreviousModalMap() : null;
		const prevMap = mapNode ? dom.findClassInstance(mapNode) : this.map;
		prevMap.addedSection = sid;
		return this.renderMoreOptionsModal(sid);
	};

	o = s.option(form.Value, 'name', _('Name'));
	o.rmempty = false;
	o.validate = valid.name;
	o = s.option(form.Value, 'address', _('Address'), _('ICMP: host/IP; TCP: host:port; HTTP: [http(s)://]host[:port][/path]'));
	o.rmempty = false;
	o.validate = valid.address;
	o = s.option(form.ListValue, 'probe', _('Probe'));
	o.value('icmp', 'icmp');
	o.value('tcp', 'tcp');
	o.value('http', 'http');
	o.default = 'icmp';
	o.rmempty = false;
	o = s.option(form.Value, 'group', _('Group'), _('Change to move this target to another group; a new name creates a new group.'));
	o.modalonly = true;
	o.rmempty = true;
	o.placeholder = 'default';
	o = s.option(form.Value, 'interval', _('Interval'));
	o.modalonly = true;
	o.rmempty = true;
	o.validate = valid.duration;
	o = s.option(form.Value, 'count', _('Probes per cycle'));
	o.modalonly = true;
	o.rmempty = true;
	o.validate = number(1, 65535, true);
	o = s.option(form.Value, 'timeout', _('Timeout'));
	o.modalonly = true;
	o.rmempty = true;
	o.validate = valid.duration;
	o = s.option(form.Value, 'min_gap', _('Minimum spacing'));
	o.modalonly = true;
	o.rmempty = true;
	o.validate = valid.duration;
	o = s.option(form.Flag, 'insecure', _('Skip TLS verification'), _('For self-signed test targets only.'));
	o.modalonly = true;
	o.default = false;
	o.rmempty = false;
	o = s.option(form.Value, 'ip', _('Connect IP'), _('Pin connection to this IP; hostname is kept for SNI/Host/cert.'));
	o.modalonly = true;
	o.rmempty = true;
	o.datatype = 'or(ipaddr,ip6addr)';
	o = s.option(form.Value, 'doh', _('DoH resolver'), _('Resolve this target via a DoH URL, e.g. https://223.5.5.5/dns-query'));
	o.modalonly = true;
	o.rmempty = true;
	o.validate = valid.doh;
	o = s.option(form.Flag, 'alert_enabled', _('Alerts enabled'));
	o.modalonly = true;
	o.default = true;
	o.rmempty = false;
	o = s.option(form.Value, 'alert_loss_pct', _('Loss threshold override (%)'));
	o.modalonly = true;
	o.rmempty = true;
	o.validate = number(0, 100, false);
	o = s.option(form.Value, 'alert_median_ms', _('Latency threshold override (ms)'));
	o.modalonly = true;
	o.rmempty = true;
	o.validate = number(0, null, false);
	o = s.option(form.Value, 'alert_for_cycles', _('Cycles to fire override'));
	o.modalonly = true;
	o.rmempty = true;
	o.validate = number(1, null, true);
	o = s.option(form.Value, 'alert_recover_cycles', _('Cycles to resolve override'));
	o.modalonly = true;
	o.rmempty = true;
	o.validate = number(1, null, true);
	o = s.option(form.Value, 'egress_device', _('Egress device'));
	o.modalonly = true;
	o.rmempty = true;
	o.placeholder = 'eth1 / tun0';
	o.validate = valid.noSpace;
	o = s.option(form.Value, 'egress_mark', _('Egress fwmark'));
	o.modalonly = true;
	o.rmempty = true;
	o.validate = number(0, 4294967295, true);
	o = s.option(form.Value, 'egress_dscp', _('Egress DSCP'));
	o.modalonly = true;
	o.rmempty = true;
	o.validate = number(0, 63, true);
	o = s.option(form.Value, 'egress_tos', _('Egress TOS'));
	o.modalonly = true;
	o.rmempty = true;
	o.validate = number(0, 255, true);
	o = s.option(form.Value, 'egress_source', _('Egress source IP'));
	o.modalonly = true;
	o.rmempty = true;
	o.datatype = 'or(ipaddr,ip6addr)';
	return s;
}

return view.extend({
	load() {
		return uci.load('pinggrid');
	},

	render() {
		const m = new form.Map('pinggrid', _('pinggrid - Targets'),
			_('Targets are grouped by their Group field. Use Add inside a group to create a target there; change the Group field in the Edit dialog to move a target or create a new group.'));

		const build = function() {
			m.children = [];
			let o;
			const gs = m.section(form.GridSection, 'group', _('Groups'));
			gs.addremove = true;
			gs.anonymous = true;
			gs.sortable = true;
			gs.nodescriptions = true;
			o = gs.option(form.Value, 'name', _('Group name'));
			o.rmempty = false;
			o.validate = valid.group;

			const groups = [];
			for (const gsec of uci.sections('pinggrid', 'group')) {
				const name = uci.get('pinggrid', gsec['.name'], 'name');
				if (name && !groups.includes(name))
					groups.push(name);
			}
			for (const t of uci.sections('pinggrid', 'target')) {
				const g = uci.get('pinggrid', t['.name'], 'group') || 'default';
				if (!groups.includes(g))
					groups.push(g);
			}
			if (!groups.length)
				groups.push('default');
			for (const g of groups)
				addTargetSection(m, g);
		};

		const orig = m.renderContents.bind(m);
		m.renderContents = function() {
			build();
			return m.loadChildren().then(orig);
		};
		return m.render();
	}
});
