# SPDX-License-Identifier: MIT
include $(TOPDIR)/rules.mk

PKG_NAME:=pinggrid
PKG_VERSION:=0.1.0
PKG_RELEASE:=7
PKG_LICENSE:=MIT

# The binary is already stripped (sstrip); keep the SDK from re-processing it.
RSTRIP:=:

include $(INCLUDE_DIR)/package.mk

define Package/pinggrid
  SECTION:=net
  CATEGORY:=Network
  TITLE:=PingGrid - embedded-first latency monitor with smoke charts
  DEPENDS:=+libmbedtls21 +ca-bundle +libgcc1 +ucode +ucode-mod-uci
endef

define Package/pinggrid/description
 PingGrid: embedded-first latency monitor: ICMP/TCP/HTTP(S) probes with per-target
 egress selection, flash-friendly persistence, web UI and webhook alerts.
endef

define Package/pinggrid/conffiles
/etc/config/pinggrid
endef

define Package/pinggrid-ui
  SECTION:=net
  CATEGORY:=Network
  TITLE:=PingGrid static web UI
  DEPENDS:=+pinggrid
  PKGARCH:=all
endef

define Package/pinggrid-ui/description
 Static HTML/JS/CSS front end for PingGrid, served by the daemon from its
 ui_dir (/usr/share/pinggrid/ui). Omit this package for API-only hosts.
endef

define Build/Prepare
	mkdir -p $(PKG_BUILD_DIR)
endef

define Build/Compile
endef

define Package/pinggrid/install
	$(INSTALL_DIR) $(1)/usr/bin
	$(INSTALL_BIN) $(CURDIR)/pinggrid $(1)/usr/bin/pinggrid
	$(INSTALL_DIR) $(1)/etc/init.d
	$(INSTALL_BIN) $(CURDIR)/files/pinggrid.init $(1)/etc/init.d/pinggrid
	$(INSTALL_DIR) $(1)/etc/config
	$(INSTALL_CONF) $(CURDIR)/files/pinggrid.config $(1)/etc/config/pinggrid
	$(INSTALL_DIR) $(1)/usr/share/pinggrid
	$(INSTALL_DATA) $(CURDIR)/files/genconfig.uc $(1)/usr/share/pinggrid/genconfig.uc
endef

define Package/pinggrid-ui/install
	$(INSTALL_DIR) $(1)/usr/share/pinggrid/ui
	$(INSTALL_DATA) $(CURDIR)/ui/index.html $(1)/usr/share/pinggrid/ui/index.html
	$(INSTALL_DATA) $(CURDIR)/ui/app.js $(1)/usr/share/pinggrid/ui/app.js
	$(INSTALL_DATA) $(CURDIR)/ui/status.html $(1)/usr/share/pinggrid/ui/status.html
	$(INSTALL_DATA) $(CURDIR)/ui/status.js $(1)/usr/share/pinggrid/ui/status.js
	$(INSTALL_DATA) $(CURDIR)/ui/style.css $(1)/usr/share/pinggrid/ui/style.css
	$(INSTALL_DATA) $(CURDIR)/ui/config.js $(1)/usr/share/pinggrid/ui/config.js
endef

$(eval $(call BuildPackage,pinggrid))
$(eval $(call BuildPackage,pinggrid-ui))
