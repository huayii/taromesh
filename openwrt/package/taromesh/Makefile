# SPDX-License-Identifier: GPL-2.0-only
#
# TaroMesh OpenWrt 包：mesh 组网节点（WireGuard 组网 + 服务发布/访问）。
# 源来自本包下的 src/（由仓库 openwrt/prepare-source.* 同步），不联网下载。
#
# 用 rustup 提供的稳定版工具链交叉编译到 aarch64-unknown-linux-musl，
# 链接器与 C 编译器用 OpenWrt 构建系统的 $(TARGET_CC)（musl gcc）。

include $(TOPDIR)/rules.mk

PKG_NAME:=taromesh
PKG_VERSION:=0.2.2
PKG_RELEASE:=1

# 本地源，不走下载（不设 PKG_SOURCE）；Build/Prepare 自行把 src/ 拷进构建目录。
PKG_BUILD_DIR:=$(BUILD_DIR)/$(PKG_NAME)-$(PKG_VERSION)
PKG_BUILD_PARALLEL:=1

include $(INCLUDE_DIR)/package.mk

# cargo feature 集合：
#   openwrt       —— headless 守护进程（关闭 RDP）
#   openwrt-web   —— 追加内嵌 HTTP 管理界面（静态 SPA + /api/call + /ws/events）
# 默认带 Web 管理界面；要出纯守护进程（更小）可改成只有 openwrt。
TAROMESH_FEATURES?=openwrt openwrt-web

# 目标三元组（MT7981B = Cortex-A53 → aarch64 musl）。
TAROMESH_RUST_TARGET:=aarch64-unknown-linux-musl
# 体积优化 profile（LTO + strip + panic=abort），见根 Cargo.toml。
TAROMESH_RUST_PROFILE:=release-openwrt

# 安装形态（可用 make 参数覆盖，脚本会各构建一次）：
#   plain      —— 二进制直接装 /usr/bin/taromesh（大 flash / extroot）
#   compressed —— gzip -9 装 /usr/lib/taromesh/taromesh.gz（小 flash，启动解压到 tmpfs）
TAROMESH_PACKAGE_VARIANT?=plain
# 更新兼容性基线（如 openwrt-19.07）。为空时 preinst 不做 runtime 守卫。
TAROMESH_RUNTIME?=

define Package/taromesh
  SECTION:=net
  CATEGORY:=Network
  TITLE:=TaroMesh mesh networking node
  URL:=https://github.com/taromesh
  # ip-full：守护进程用 `ip route replace` / `ip addr replace`，BusyBox 的
  # ip 子集可能不支持 replace，装完整 iproute2 保证兼容。
  DEPENDS:=+kmod-tun +libpthread +ip-full +libustream-mbedtls +ca-bundle
endef

define Package/taromesh/description
 TaroMesh mesh node: WireGuard 组网、服务发布/访问、QUIC/SCTP 数据面。
endef

define Package/taromesh/conffiles
/etc/taromesh/config.ini
endef

define Package/taromesh/preinst
#!/bin/sh
# 阻止旧更新脚本把不兼容 runtime 的 IPK 装到设备（值由构建参数注入）。
RUNTIME='$(TAROMESH_RUNTIME)'
if [ -n "$$RUNTIME" ] && [ -z "$${IPKG_INSTROOT:-}" ]; then
	rel=""
	if [ -f /etc/openwrt_release ]; then
		rel=$$(sed -n "s/^DISTRIB_RELEASE=['\"]\{0,1\}\([^'\"]*\).*/\1/p" /etc/openwrt_release 2>/dev/null | head -n1)
	fi
	mm=$$(printf '%s' "$$rel" | sed -n 's/^\([0-9][0-9]*\.[0-9][0-9]*\).*/\1/p')
	if [ -n "$$mm" ]; then
		actual="openwrt-$$mm"
		if [ "$$actual" != "$$RUNTIME" ]; then
			echo "TaroMesh: runtime 不匹配（设备 $$actual，安装包 $$RUNTIME），已中止安装" >&2
			exit 1
		fi
	else
		echo "TaroMesh: 无法识别设备 OpenWrt 版本，跳过 runtime 守卫" >&2
	fi
fi
exit 0
endef

define Build/Prepare
	rm -rf $(PKG_BUILD_DIR)
	$(INSTALL_DIR) $(PKG_BUILD_DIR)
	# 排除 src/target（本地调试交叉编译可能留下 GB 级产物，不该被拷进构建目录）。
	(cd $(CURDIR)/src && tar -cf - --exclude=./target .) | (cd $(PKG_BUILD_DIR) && tar -xf -)
	# tar 保留了源码的旧 mtime，而依赖缓存（CARGO_TARGET_DIR）里的产物更"新"，
	# cargo 会据此判定"无需重编"——改了代码却产出旧二进制。每次构建都把自己
	# 的 crates 标高：只有工作区代码重编，vendor 依赖照旧走缓存。
	cd $(PKG_BUILD_DIR) && find crates -type f -exec touch {} + && touch Cargo.toml
endef

# cargo 路径：buildroot 的嵌套 make 对 recipe 里的 `$$` 处理不可靠（实测
# `$$HOME` 被塌成空），这里在解析期用 make 变量 $(HOME) 拼成绝对路径。
# 可用 TAROMESH_CARGO 覆盖（例如 CI 里换工具链位置）。
TAROMESH_CARGO:=$(if $(TAROMESH_CARGO_OVERRIDE),$(TAROMESH_CARGO_OVERRIDE),$(HOME)/.cargo/bin/cargo)

# cargo 产物目录放在 PKG_BUILD_DIR 之外：Build/Prepare 每次都 `rm -rf` 构建目录，
# target/ 一起被删 → 每次改一行代码都要全量重编十几分钟。固定到外部目录后
# 只有改动的 crate 会重编（依赖缓存可跨多次构建复用）。
TAROMESH_CARGO_TARGET_DIR?=$(HOME)/openwrt/cargo-target

define Build/Compile
	( \
		set -e; \
		export PATH="$(HOME)/.cargo/bin:$(PATH)"; \
		export CARGO_BUILD_TARGET=$(TAROMESH_RUST_TARGET); \
		export CARGO_TARGET_DIR=$(TAROMESH_CARGO_TARGET_DIR); \
		export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER="$(TARGET_CC)"; \
		export CC_aarch64_unknown_linux_musl="$(TARGET_CC)"; \
		export AR_aarch64_unknown_linux_musl="$(TARGET_AR)"; \
		cd $(PKG_BUILD_DIR); \
		$(TAROMESH_CARGO) build --profile $(TAROMESH_RUST_PROFILE) -p client --bin client \
			--no-default-features --features "$(TAROMESH_FEATURES)"; \
	)
endef

define Package/taromesh/install
	if [ "$(TAROMESH_PACKAGE_VARIANT)" = "compressed" ]; then \
	  $(INSTALL_DIR) $(1)/usr/lib/taromesh; \
	  gzip -9 -c $(TAROMESH_CARGO_TARGET_DIR)/$(TAROMESH_RUST_TARGET)/$(TAROMESH_RUST_PROFILE)/client > $(1)/usr/lib/taromesh/taromesh.gz; \
	  chmod 0644 $(1)/usr/lib/taromesh/taromesh.gz; \
	else \
	  $(INSTALL_DIR) $(1)/usr/bin; \
	  $(INSTALL_BIN) $(TAROMESH_CARGO_TARGET_DIR)/$(TAROMESH_RUST_TARGET)/$(TAROMESH_RUST_PROFILE)/client $(1)/usr/bin/taromesh; \
	fi
	$(INSTALL_DIR) $(1)/usr/lib/taromesh
	echo "$(TAROMESH_RUNTIME)" > $(1)/usr/lib/taromesh/update-runtime
	$(INSTALL_DIR) $(1)/etc/init.d $(1)/etc/taromesh $(1)/etc/rc.d
	$(INSTALL_BIN) $(CURDIR)/files/taromesh.init $(1)/etc/init.d/taromesh
	# 中继（STA）凭据备份：helper + 每次开机的备份服务。
	# 密码只落在 /etc/taromesh/sta-backup（0600），不写日志、不回显。
	$(INSTALL_DIR) $(1)/usr/sbin
	$(INSTALL_BIN) $(CURDIR)/files/taromesh-sta-backup $(1)/usr/sbin/taromesh-sta-backup
	$(INSTALL_BIN) $(CURDIR)/files/taromesh-sta-backup.init $(1)/etc/init.d/taromesh-sta-backup
	ln -sf ../init.d/taromesh-sta-backup $(1)/etc/rc.d/S96taromesh-sta-backup
	# 自动更新脚本（查询/下载/校验/opkg 安装），独立于数据面。
	$(INSTALL_DIR) $(1)/usr/sbin
	$(INSTALL_BIN) $(CURDIR)/files/taromesh-update.sh $(1)/usr/sbin/taromesh-update
	$(INSTALL_CONF) $(CURDIR)/files/config.ini $(1)/etc/taromesh/config.ini
	# 开机自启（等价 /etc/init.d/taromesh enable）。
	ln -sf ../init.d/taromesh $(1)/etc/rc.d/S95taromesh
	# LuCI「服务 → TaroMesh」入口：跳转到守护进程自带的 Web 管理界面。
	$(INSTALL_DIR) $(1)/usr/lib/lua/luci/controller
	$(INSTALL_DATA) $(CURDIR)/files/taromesh.lua $(1)/usr/lib/lua/luci/controller/taromesh.lua
	# LuCI 菜单图标（由 scripts/gen-icons.py 从品牌矢量生成）。
	$(INSTALL_DIR) $(1)/www/luci-static/resources/icons
	$(INSTALL_DATA) $(CURDIR)/files/taromesh.png $(1)/www/luci-static/resources/icons/taromesh.png
	$(INSTALL_DATA) $(CURDIR)/files/taromesh.xpm $(1)/www/luci-static/resources/icons/taromesh.xpm
	# 自签 signal 服务器的 CA（`[Service] signal_ca_file`，相对 /etc/taromesh）。
	# 当前内置的是开发环境 CA（certs/dev-ca.crt），生产替换成自己的。
	$(INSTALL_DIR) $(1)/etc/taromesh/certs
	$(INSTALL_DATA) $(CURDIR)/files/certs/dev-ca.crt $(1)/etc/taromesh/certs/dev-ca.crt
endef

$(eval $(call BuildPackage,taromesh))
