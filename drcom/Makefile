include $(TOPDIR)/rules.mk

PKG_NAME:=drcom
PKG_VERSION:=2.0.0
PKG_RELEASE:=3

PKG_MAINTAINER:=ymylive
PKG_LICENSE:=AGPL-3.0-or-later
PKG_LICENSE_FILES:=src/LICENSE
PKG_BUILD_PARALLEL:=1

include $(INCLUDE_DIR)/package.mk

define Package/drcom
  SECTION:=net
  CATEGORY:=Network
  TITLE:=OpenWrt DrCOM client service with LuCI dashboard
  URL:=https://github.com/ymylive/drcom
  DEPENDS:=+libgcc +luci-base +luci-lua-runtime
endef

define Package/drcom/description
 Rust DrCOM client for OpenWrt with a LuCI control panel, configuration
 validation, live logs and network diagnostics.
endef

define Package/drcom/conffiles
/etc/drcom.conf
endef

define Package/drcom/postinst
#!/bin/sh
[ -n "$$IPKG_INSTROOT" ] && exit 0
if [ -x /etc/init.d/uhttpd ]; then
  /etc/init.d/uhttpd reload >/dev/null 2>&1 || true
fi
exit 0
endef

define Package/drcom/prerm
#!/bin/sh
[ -n "$$IPKG_INSTROOT" ] && exit 0
exit 0
endef

define Build/Prepare
	$(INSTALL_DIR) $(PKG_BUILD_DIR)
	$(CP) ./src ./Cargo.toml ./Cargo.lock ./build-rust.sh $(PKG_BUILD_DIR)/
endef

define Build/Compile
	STAGING_DIR="$(STAGING_DIR)" bash $(PKG_BUILD_DIR)/build-rust.sh \
		"$(ARCH_PACKAGES)" "$(TARGET_CC)"
endef

define Package/drcom/install
	$(INSTALL_DIR) $(1)/usr/bin
	$(INSTALL_BIN) $(PKG_BUILD_DIR)/drcom $(1)/usr/bin/drcom
	$(INSTALL_DIR) $(1)/etc
	$(INSTALL_CONF) ./files/etc/drcom.conf $(1)/etc/drcom.conf
	$(INSTALL_DIR) $(1)/etc/init.d
	$(INSTALL_BIN) ./files/etc/init.d/drcom $(1)/etc/init.d/drcom
	$(INSTALL_DIR) $(1)/usr/lib/lua/luci/controller
	$(INSTALL_DATA) ./files/usr/lib/lua/luci/controller/drcom.lua $(1)/usr/lib/lua/luci/controller/drcom.lua
	$(INSTALL_DIR) $(1)/usr/lib/lua/luci/view/drcom
	$(INSTALL_DATA) ./files/usr/lib/lua/luci/view/drcom/form.htm $(1)/usr/lib/lua/luci/view/drcom/form.htm
endef

$(eval $(call BuildPackage,drcom))
