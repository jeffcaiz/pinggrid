# SPDX-License-Identifier: MIT
include $(TOPDIR)/rules.mk

PKG_NAME:=pinggrid
PKG_VERSION:=0.1.0
PKG_RELEASE:=1
PKG_LICENSE:=MIT

# The binary is already stripped and UPX-packed (no section headers).
RSTRIP:=:

include $(INCLUDE_DIR)/package.mk

define Package/pinggrid
  SECTION:=net
  CATEGORY:=Network
  TITLE:=Embedded-first latency monitor with smoke charts
  DEPENDS:=+libmbedtls21 +ca-bundle +libgcc1
endef

define Package/pinggrid/description
 Embedded-first latency monitor: ICMP/TCP/HTTP(S) probes with per-target
 egress selection, flash-friendly persistence, web UI and webhook alerts.
endef

define Package/pinggrid/conffiles
/etc/pinggrid/config.toml
endef

define Package/pinggrid-ui
  SECTION:=net
  CATEGORY:=Network
  TITLE:=pinggrid static web UI
  DEPENDS:=+pinggrid
  PKGARCH:=all
endef

define Package/pinggrid-ui/description
 Static HTML/JS/CSS front end for pinggrid, served by the daemon from its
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
	$(INSTALL_DIR) $(1)/etc/pinggrid
	$(INSTALL_CONF) $(CURDIR)/files/pinggrid.toml $(1)/etc/pinggrid/config.toml
endef

define Package/pinggrid-ui/install
	$(INSTALL_DIR) $(1)/usr/share/pinggrid/ui
	$(INSTALL_DATA) $(CURDIR)/ui/index.html $(1)/usr/share/pinggrid/ui/index.html
	$(INSTALL_DATA) $(CURDIR)/ui/app.js $(1)/usr/share/pinggrid/ui/app.js
	$(INSTALL_DATA) $(CURDIR)/ui/style.css $(1)/usr/share/pinggrid/ui/style.css
endef

$(eval $(call BuildPackage,pinggrid))
$(eval $(call BuildPackage,pinggrid-ui))
