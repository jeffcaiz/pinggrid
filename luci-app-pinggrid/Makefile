# SPDX-License-Identifier: MIT
include $(TOPDIR)/rules.mk

PKG_NAME:=luci-app-pinggrid
PKG_VERSION:=0.1.0
PKG_RELEASE:=6
PKG_LICENSE:=MIT

include $(INCLUDE_DIR)/package.mk

define Package/luci-app-pinggrid
  SECTION:=luci
  CATEGORY:=LuCI
  SUBMENU:=3. Applications
  TITLE:=PingGrid dashboard for LuCI
  DEPENDS:=+luci-base +ucode-mod-fs +ucode-mod-socket +pinggrid +pinggrid-ui
  PKGARCH:=all
endef

define Package/luci-app-pinggrid/description
 Shows the PingGrid smoke charts inside LuCI (Services -> pinggrid) using
 the LuCI session login. API requests are proxied to the local daemon.
endef

define Build/Prepare
	mkdir -p $(PKG_BUILD_DIR)
endef

define Build/Compile
endef

define Package/luci-app-pinggrid/install
	$(INSTALL_DIR) $(1)/www/luci-static/resources/view/pinggrid
	$(INSTALL_DATA) $(CURDIR)/htdocs/luci-static/resources/view/pinggrid/dashboard.js $(1)/www/luci-static/resources/view/pinggrid/dashboard.js
	$(INSTALL_DATA) $(CURDIR)/htdocs/luci-static/resources/view/pinggrid/status.js $(1)/www/luci-static/resources/view/pinggrid/status.js
	$(INSTALL_DATA) $(CURDIR)/htdocs/luci-static/resources/view/pinggrid/targets.js $(1)/www/luci-static/resources/view/pinggrid/targets.js
	$(INSTALL_DATA) $(CURDIR)/htdocs/luci-static/resources/view/pinggrid/alerts.js $(1)/www/luci-static/resources/view/pinggrid/alerts.js
	$(INSTALL_DATA) $(CURDIR)/htdocs/luci-static/resources/view/pinggrid/settings.js $(1)/www/luci-static/resources/view/pinggrid/settings.js
	$(INSTALL_DIR) $(1)/usr/share/luci/menu.d
	$(INSTALL_DATA) $(CURDIR)/root/usr/share/luci/menu.d/luci-app-pinggrid.json $(1)/usr/share/luci/menu.d/luci-app-pinggrid.json
	$(INSTALL_DIR) $(1)/usr/share/rpcd/acl.d
	$(INSTALL_DATA) $(CURDIR)/root/usr/share/rpcd/acl.d/luci-app-pinggrid.json $(1)/usr/share/rpcd/acl.d/luci-app-pinggrid.json
	$(INSTALL_DIR) $(1)/usr/share/ucode/luci/controller
	$(INSTALL_DATA) $(CURDIR)/ucode/controller/pinggrid.uc $(1)/usr/share/ucode/luci/controller/pinggrid.uc
endef

$(eval $(call BuildPackage,luci-app-pinggrid))
