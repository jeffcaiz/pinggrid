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
};

return view.extend({
	load() {
		return uci.load('pinggrid');
	},

	render() {
		let m, s, o;
		m = new form.Map('pinggrid', _('pinggrid'),
			_('Latency monitor settings. Saved to /etc/config/pinggrid; the service regenerates /etc/pinggrid/config.toml and restarts when changes are applied. Targets are grouped by their Group field; edit a target to move it to another group or type a new group name to create one.'));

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
		o.validate = valid.duration;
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

		s = m.section(form.NamedSection, 'global', 'alert', _('Alert defaults'));
		s.addremove = false;
		o = s.option(form.Value, 'webhook', _('Webhook URL'), _('JSON POST endpoint; certificates are always verified.'));
		o.placeholder = 'https://hooks.example.com/notify';
		o.rmempty = true;
		o.validate = valid.webhook;
		o = s.option(form.Value, 'timeout', _('Webhook timeout'));
		o.placeholder = '5s';
		o.rmempty = true;
		o.validate = valid.duration;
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

		const groups = [];
		for (const t of uci.sections('pinggrid', 'target')) {
			const g = uci.get('pinggrid', t['.name'], 'group') || 'default';
			if (!groups.includes(g))
				groups.push(g);
		}
		if (!groups.length)
			groups.push('default');

		const addTargetFields = function(s, groupName) {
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
		};

		for (const g of groups)
			addTargetFields(m.section(form.GridSection, 'target', _('Group: %s').format(g)), g);

		let activeTab = 'general';
		try { activeTab = sessionStorage.getItem('pinggrid-settings-tab') || 'general'; } catch (e) {}

		const wrapTabs = function(mapEl) {
			const secs = Array.from(mapEl.children).filter((n) => n.classList && n.classList.contains('cbi-section'));
			const find = (id) => secs.find((sec) => sec.querySelector('[id="' + id + '"]'));
			const main = find('widget.cbid.pinggrid.main.listen');
			const probe = find('widget.cbid.pinggrid.defaults.interval');
			const storage = find('widget.cbid.pinggrid.storage.dir');
			const alert = find('widget.cbid.pinggrid.global.webhook');
			if (!main || !probe || !storage || !alert)
				return mapEl;
			const targetSecs = secs.filter((sec) => sec !== main && sec !== probe && sec !== storage && sec !== alert);
			const defs = [
				{ id: 'general', title: _('General'), sections: [main, probe] },
				{ id: 'targets', title: _('Targets'), sections: targetSecs },
				{ id: 'storage', title: _('Storage'), sections: [storage] },
				{ id: 'alerts', title: _('Alerts'), sections: [alert] },
			];
			const menu = E('ul', { 'class': 'cbi-tabmenu' });
			const panes = [];
			const select = function(id) {
				activeTab = id;
				try { sessionStorage.setItem('pinggrid-settings-tab', id); } catch (e) {}
				menu.querySelectorAll('li').forEach((li) => {
					const on = li.getAttribute('data-tab') === id;
					li.classList.toggle('cbi-tab', on);
					li.classList.toggle('cbi-tab-disabled', !on);
				});
				panes.forEach((p) => { p.style.display = p.getAttribute('data-tab') === id ? '' : 'none'; });
			};
			for (const def of defs) {
				menu.appendChild(E('li', { 'class': 'cbi-tab-disabled', 'data-tab': def.id },
					E('a', { href: '#', click: (ev) => { ev.preventDefault(); select(def.id); } }, def.title)));
				const pane = E('div', { 'class': 'cbi-tabpane', 'data-tab': def.id, style: 'display:none' });
				def.sections.forEach((sec) => pane.appendChild(sec));
				panes.push(pane);
			}
			const box = E('div', {}, []);
			box.appendChild(menu);
			panes.forEach((p) => box.appendChild(p));
			mapEl.appendChild(box);
			select(defs.some((d) => d.id === activeTab) ? activeTab : 'general');
			return mapEl;
		};

		const origRenderContents = m.renderContents.bind(m);
		m.renderContents = function() {
			return origRenderContents().then(wrapTabs);
		};

		return m.render();
	}
});
