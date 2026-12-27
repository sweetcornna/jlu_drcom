-- Lua 5.1. Simulate LuCI requests without touching the router or starting services.
local conf, tmp = "/etc/drcom.conf", "/etc/.drcom.Ab1234"
local sample = assert(io.open("drcom/files/etc/drcom.conf")):read("*a")
local files = { [conf] = sample }
local form, status, response, page, log, port, pid = {}, nil, nil, nil, "", "", ""
local restarts, fail_write, fail_rename = 0, false, false
local context = { authtoken = "test-token" }
package.loaded["luci.dispatcher"] = {context=context, build_url=function(...) return table.concat({...}, "/") end}
package.loaded["luci.http"] = {
	getenv=function() return "POST" end, formvalue=function(k) return form[k] end,
	header=function() end, prepare_content=function() end,
	status=function(code) status=code end, write=function(body) response=body end
}
package.loaded["luci.i18n"] = { translate=function(s) return s end }
package.loaded["luci.jsonc"] = { stringify=function(t) return t end }
package.loaded["luci.template"] = {render=function(_, p) page=p end}
package.loaded["nixio.fs"] = {
	access=function() return true end,
	readfile=function(p) return files[p] end,
	writefile=function(p,s) assert(p == tmp) if not fail_write then files[p]=s return #s end end,
	chmod=function(p,mode) assert(p == tmp and mode == "0600") return true end,
	rename=function(p,q)
		assert(p == tmp and q == conf)
		if fail_rename then return false end
		files[q],files[p]=files[p],nil
		return true
	end,
	unlink=function(p) assert(p == tmp) files[p]=nil end
}
package.loaded["luci.sys"] = {
	exec=function(cmd)
		if cmd:match("^mktemp ") then return tmp end
		if cmd:match("^pidof ") then return pid end
		if cmd:match("^tail ") then return log end
		if cmd:match("^%(ss ") then return port end
		if cmd:find("--check",1,true) then
			local path = assert(cmd:match("%-c '([^']+)'"))
			if files[path]:find("invalid") then return "drcom: Invalid host_ip on line 17" end
			return "Configuration OK\n"
		end
		return ""
	end,
	call=function(cmd)
		if cmd:match("^/etc/init.d/drcom restart ") then restarts=restarts+1 end
		return 0
	end
}

dofile("drcom/files/usr/lib/lua/luci/controller/drcom.lua")
local app = luci.controller.drcom
form = { service_action="save_restart", conf="invalid", token="" }
app.render_form()
assert(status == 403 and files[conf] == sample and page.conf == form.conf and restarts == 0)
form.token=context.authtoken
app.render_form()
assert(page.message_type == "error" and page.conf == "invalid")
assert(files[conf] == sample and not files[tmp] and restarts == 0)
form.conf=sample .. "\n# changed\r\n"
fail_write=true
app.render_form()
assert(page.message_type == "error" and files[conf] == sample and restarts == 0)
fail_write,fail_rename=false,true
app.render_form()
assert(page.message_type == "error" and not files[tmp] and files[conf] == sample and restarts == 0)
fail_rename=false
pid,log,port="42","Keepalive in loop.",'UNCONN 0 0 0.0.0.0:61440 0.0.0.0:* users:(("drcom",pid=42,fd=3))'
app.render_form()
assert(page.message_type == "success" and files[conf]:match("# changed\n$") and restarts == 1)
assert(page.status.network.challenge_code == "authenticated" and not page.status.network.port_blocked)
form.logs="1"
app.status_json()
assert(response.logs == log and response.config.valid and not response.config.password)
form.logs=nil
app.status_json()
assert(not response.logs)
form.action="restart"
port=port:gsub("pid=42", "pid=421")
app.service_action()
assert(response.ok and not response.error and response.status.network.port_blocked and restarts == 2)
assert(not response.status.logs and not response.status.config.password)
form.action="invalid"
app.service_action()
assert(not response.ok and restarts == 2)
-- New sessions and confirmed keepalives invalidate past routing and login errors.
port="udp 0 0 0.0.0.0:61440 0.0.0.0:* 42/drcom"
log="Keepalive in loop.\n[drcom-init] port 61440 already free\nNetwork unreachable (os error 101)"
app.render_form()
assert(page.status.network.challenge_code == "unreachable")
assert(page.status.errors[1].title_key == "issue.serverNoResponse.title")
log=log.."\n[drcom-init] port 61440 already free"
app.render_form()
assert(page.status.network.challenge_code == "idle" and #page.status.errors == 0)
log=log.."\nUDP response timeout. Resending packet (1).\n<<< Logged in >>>\nKeepalive in loop."
app.render_form()
assert(page.status.network.challenge_code == "authenticated" and #page.status.errors == 0)
assert(page.status.network.port_mode == "listening" and page.status.logs == log)
local before=restarts
form.action="restart"
context.authtoken=""
app.service_action()
assert(status == 403 and not response.ok and restarts == before)
print("LuCI controller OK")
