-- LuCI 菜单入口：在「服务」下增加「TaroMesh」，点击跳转到 taromesh 守护进程
-- 自带的内嵌 Web 管理界面（默认 http://<路由器>:7081/）。
--
-- 该界面是 taromesh 自己的 axum 服务（与 LuCI 独立），使用 config.ini `[Web]`
-- 段的用户名/密码（HTTP Basic）。LuCI 只负责提供入口。
--
-- 菜单图标由 openwrt/package/taromesh/files/taromesh.png 提供（安装到
-- /www/luci-static/resources/icons/），与桌面/移动端共用同一份品牌矢量。
module("luci.controller.taromesh", package.seeall)

local fs = require "nixio.fs"

-- 与守护进程默认监听端口一致；若改了 TAROMESH_WEB_LISTEN，这里一并修改。
local WEB_PORT = "7081"

function index()
	-- 未安装 taromesh 时不显示菜单。
	-- aarch64 装未压缩的 /usr/bin/taromesh；MIPS（16MB flash）只装压缩包，
	-- 启动时由 init 脚本解压到 /tmp 执行（见 taromesh.init）。
	if not (fs.access("/usr/bin/taromesh") or fs.access("/usr/lib/taromesh/taromesh.gz")) then
		return
	end
	entry({"admin", "services", "taromesh"}, call("action_taromesh"), _("TaroMesh"), 60)
end

function action_taromesh()
	local host = luci.http.getenv("HTTP_HOST") or "127.0.0.1"
	-- 去掉 HTTP_HOST 里的端口（LuCI 可能监听 80/443 或其它端口）。
	host = host:gsub(":%d+$", "")
	luci.http.redirect("http://" .. host .. ":" .. WEB_PORT .. "/")
end
