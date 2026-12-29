-- LuCI 菜单入口：在「服务」下增加「TaroMesh」，点击跳转到 taromesh 守护进程
-- 自带的内嵌 Web 管理界面。
--
-- 该界面是 taromesh 自己的 axum 服务（与 LuCI 独立）。LuCI 只负责提供入口。
--
-- 菜单图标由 openwrt/package/taromesh/files/taromesh.png 提供（安装到
-- /www/luci-static/resources/icons/），与桌面/移动端共用同一份品牌矢量。
--
-- 注意（刷机实测踩过的坑）：**模块顶层不能留 local**。
-- LuCI 的 ccache 会把控制器 chunk 用 string.dump 成字节码缓存到
-- /tmp/luci-modulecache/，再用 loadfile 还原；字节码里的模块级 upvalue 不会
-- 被恢复，于是 "local fs = require 'nixio.fs'" 在 index() 里变成 nil，报
--   taromesh.lua:20: attempt to index upvalue 'fs' (a nil value)
-- 整个 LuCI 直接 500，且重启后缓存重建又是坏的。
-- 因此所有 require / 常量都必须放进函数体内。

module("luci.controller.taromesh", package.seeall)

function index()
	local fs = require "nixio.fs"

	-- 未安装 taromesh 时不显示菜单。
	-- aarch64 装未压缩的 /usr/bin/taromesh；MIPS（16MB flash）只装压缩包，
	-- 启动时由 init 脚本解压到 /tmp 执行（见 taromesh.init）。
	if not (fs.access("/usr/bin/taromesh") or fs.access("/usr/lib/taromesh/taromesh.gz")) then
		return
	end
	entry({"admin", "services", "taromesh"}, call("action_taromesh"), _("TaroMesh"), 60)
end

-- 推导内嵌 Web 的实际监听端口。
--
-- 优先级与守护进程一致（crates/client/src/daemon.rs）：
--   环境变量 TAROMESH_WEB_LISTEN > config.ini 的 [Web] listen > 7081
-- 定制固件把 config.ini 的 [Web] listen 设为 0.0.0.0:80（标准 ipk 仍为 7081）；
-- 旧固件也可能在 init 里注入地址。因此这里先读 env，再回退读 config.ini。
function web_port()
	local fs = require "nixio.fs"
	local port

	-- 1) 旧固件可能在 /etc/init.d/taromesh 里写 TAROMESH_WEB_LISTEN（兼容读取）
	local init = "/etc/init.d/taromesh"
	if fs.access(init) then
		local fh = io.open(init, "r")
		if fh then
			for line in fh:lines() do
				local value = line:match("TAROMESH_WEB_LISTEN=([0-9%.%w%[%]:]+)")
				if value then
					local p = value:match(":(%d+)$")
					if p then
						port = p
						break
					end
				end
			end
			fh:close()
		end
	end

	-- 2) /etc/taromesh/config.ini 的 [Web] listen
	if not port then
		local cfg = "/etc/taromesh/config.ini"
		if fs.access(cfg) then
			local fh = io.open(cfg, "r")
			if fh then
				local in_web = false
				for line in fh:lines() do
					local section = line:match("^%s*%[([^%]]+)%]")
					if section then
						in_web = (section == "Web")
					elseif in_web then
						local value = line:match("^%s*listen%s*=%s*(.-)%s*$")
						if value and value ~= "" then
							port = value:match(":(%d+)$")
							if port then
								break
							end
						end
					end
				end
				fh:close()
			end
		end
	end

	-- 3) 守护进程的缺省端口
	return port or "7081"
end

function action_taromesh()
	local host = luci.http.getenv("HTTP_HOST") or "127.0.0.1"
	-- 去掉 HTTP_HOST 里可能带的端口（LuCI 可能监听 80/443/8080…）。
	host = host:gsub(":%d+$", "")
	-- 去掉 IPv6 字面量的方括号，重新拼成 [addr]:port。
	local bare = host:gsub("^%[", ""):gsub("%]$", "")
	if bare:find(":") then
		luci.http.redirect("http://[" .. bare .. "]:" .. web_port() .. "/")
	else
		luci.http.redirect("http://" .. bare .. ":" .. web_port() .. "/")
	end
end
