--- Tests for Client:hello/put/introspect/eval/watch, and
--- for the unsupported-capability path (a backend that omits an optional
--- method) — against a mock backend, matching test_client.lua's pattern.

return function(suite, test, skip, assert_eq, assert_true, assert_nil, assert_not_nil)
  local client_mod  = require("beachcomber.client")
  local Client      = client_mod.Client

  local function make_backend(overrides)
    local backend = { name = function(_) return "mock" end }
    for k, v in pairs(overrides or {}) do backend[k] = v end
    return backend
  end

  -- ── hello ─────────────────────────────────────────────────────────────────

  suite("Client:hello")

  test("hello returns protocol_version and daemon_version", function()
    local backend = make_backend({
      hello = function() return { ok = true, data = { protocol_version = "1", daemon_version = "0.9.0" } } end,
    })
    local info, err = Client.new(backend):hello()
    assert_nil(err)
    assert_eq(info.protocol_version, "1")
    assert_eq(info.daemon_version, "0.9.0")
  end)

  test("hello defaults empty strings when data missing", function()
    local backend = make_backend({ hello = function() return { ok = true } end })
    local info, err = Client.new(backend):hello()
    assert_nil(err)
    assert_eq(info.protocol_version, "")
    assert_eq(info.daemon_version, "")
  end)

  test("hello returns nil+Error on backend error", function()
    local backend = make_backend({
      hello = function() return { ok = false, error = { kind = "server_error", message = "not implemented" } } end,
    })
    local info, err = Client.new(backend):hello()
    assert_nil(info)
    assert_not_nil(err)
  end)

  test("hello returns Error.unsupported when the backend omits it", function()
    local backend = make_backend({})
    local info, err = Client.new(backend):hello()
    assert_nil(info)
    assert_eq(err.kind, "unsupported")
    assert_true(tostring(err):find("mock", 1, true) ~= nil, "unsupported error should name the transport")
  end)

  -- ── refresh ───────────────────────────────────────────────────────────────

  suite("Client:refresh")

  test("refresh returns Error.unsupported when the backend omits it", function()
    -- Both shipped backends have it (the ffi tier's `bc_refresh`, the
    -- subprocess tier's `comb refresh`); this is the contract for one that
    -- does not.
    local ok, err = Client.new(make_backend({})):refresh("git")
    assert_nil(ok)
    assert_eq(err.kind, "unsupported")
    assert_true(tostring(err):find("mock", 1, true) ~= nil, "unsupported error should name the transport")
  end)

  -- ── put ────────────────────────────────────────────────────────

  suite("Client:put")

  test("put forwards key, data, and the ttl and path options", function()
    local seen
    local backend = make_backend({
      put = function(_, key, data, ttl, path) seen = { key = key, data = data, ttl = ttl, path = path }; return { ok = true } end,
    })
    local ok, err = Client.new(backend):put("mykey", { color = "blue" }, { ttl = "60s", path = "/p" })
    assert_nil(err)
    assert_true(ok)
    assert_eq(seen.key, "mykey")
    assert_eq(seen.data.color, "blue")
    assert_eq(seen.ttl, "60s")
    assert_eq(seen.path, "/p")
  end)

  test("put returns nil, Error on backend error, as every method does", function()
    local backend = make_backend({
      put = function() return { ok = false, error = { kind = "server_error", message = "must be a JSON object" } } end,
    })
    local ok, err = Client.new(backend):put("mykey", "not-an-object")
    assert_nil(ok)
    assert_eq(err.kind, "server_error")
    assert_eq(err.message, "must be a JSON object")
  end)

  test("put(key, nil) forwards a nil data, which encodes as null", function()
    local seen = { called = false }
    local backend = make_backend({
      put = function(_, key, data, ttl, path) seen = { called = true, key = key, data = data, path = path }; return { ok = true } end,
    })
    local ok, err = Client.new(backend):put("mykey", nil, { path = "/somepath" })
    assert_nil(err)
    assert_true(ok)
    assert_true(seen.called)
    assert_eq(seen.key, "mykey")
    assert_nil(seen.data)
    assert_eq(seen.path, "/somepath")
    assert_eq(require("beachcomber.json").encode(nil), "null")
  end)

  -- ── introspect ────────────────────────────────────────────────────────────

  suite("Client:introspect")

  test("introspect daemon returns typed daemon shape", function()
    local backend = make_backend({
      introspect = function(_, subject) return { ok = true, data = { pid = 1234, version = "0.9.0" } } end,
    })
    local result, err = Client.new(backend):introspect("daemon")
    assert_nil(err)
    assert_eq(result.subject, "daemon")
    assert_eq(result.daemon.pid, 1234)
    assert_nil(result.other)
  end)

  test("introspect non-daemon subject returns other", function()
    local backend = make_backend({
      introspect = function() return { ok = true, data = { entries = 5 } } end,
    })
    local result, err = Client.new(backend):introspect("cache")
    assert_nil(err)
    assert_eq(result.subject, "cache")
    assert_nil(result.daemon)
    assert_eq(result.other.entries, 5)
  end)

  test("introspect forwards subject and the duration_secs option", function()
    local seen
    local backend = make_backend({
      introspect = function(_, subject, duration_secs) seen = { subject = subject, duration_secs = duration_secs }; return { ok = true, data = {} } end,
    })
    Client.new(backend):introspect("timers", { duration_secs = 30 })
    assert_eq(seen.subject, "timers")
    assert_eq(seen.duration_secs, 30)
  end)

  test("introspect returns Error.unsupported when the backend omits it", function()
    local result, err = Client.new(make_backend({})):introspect("daemon")
    assert_nil(result)
    assert_eq(err.kind, "unsupported")
  end)

  -- ── eval ──────────────────────────────────────────────────────────────────

  suite("Client:eval")

  test("eval forwards exactly template, cwd, env", function()
    local seen, nargs
    local backend = make_backend({
      eval = function(_, ...)
        nargs = select("#", ...)
        local template, cwd, env = ...
        seen = { template = template, cwd = cwd, env = env }
        return { ok = true, data = "rendered" }
      end,
    })
    local value = Client.new(backend):eval("{{ git.branch }}", { cwd = "/repo", env = { X = "1" } })
    assert_eq(value, "rendered")
    assert_eq(nargs, 3)
    assert_eq(seen.template, "{{ git.branch }}")
    assert_eq(seen.cwd, "/repo")
    assert_eq(seen.env.X, "1")
  end)

  -- ── watch / WatchStream ───────────────────────────────────────────────────

  suite("Client:watch and WatchStream")

  test("watch opens via the backend with the cwd and env, and returns a WatchStream", function()
    local opened_with
    local watch_handle = {
      next_event = function(_, timeout_ms) return { data = 42 }, nil, "event" end,
      cancel = function(_) end,
      close = function(_) end,
    }
    local backend = make_backend({
      watch_open = function(_, key, cwd, env)
        opened_with = { key = key, cwd = cwd, env = env }
        return watch_handle
      end,
    })
    local stream, err = Client.new(backend):watch("fixture.count", { cwd = "/repo", env = { X = "1" } })
    assert_nil(err)
    assert_not_nil(stream)
    assert_eq(opened_with.key, "fixture.count")
    assert_eq(opened_with.cwd, "/repo")
    assert_eq(opened_with.env.X, "1")

    local ev = stream:next_event()
    assert_eq(ev.data, 42)
  end)

  test("watch with no opts is the global entry and no environment", function()
    local opened_with
    local backend = make_backend({
      watch_open = function(_, key, cwd, env)
        opened_with = { cwd = cwd, env = env }
        return { next_event = function() return nil, nil, "eof" end, close = function() end }
      end,
    })
    Client.new(backend):watch("k")
    assert_nil(opened_with.cwd, "no cwd is the global entry, not \".\"")
    assert_nil(opened_with.env, "no env is none, not an empty table")
  end)

  test("eval with no opts is the global entry and no environment", function()
    local seen
    local backend = make_backend({
      eval = function(_, template, cwd, env) seen = { cwd = cwd, env = env }; return { ok = true, data = 1 } end,
    })
    assert_eq(Client.new(backend):eval("{{ 1 }}"), 1)
    assert_nil(seen.cwd, "no cwd is the global entry, not \".\"")
    assert_nil(seen.env, "no env is none, not an empty table")
  end)

  test("WatchStream:next_event with no timeout waits indefinitely", function()
    local seen
    local watch_handle = { next_event = function(_, timeout_ms) seen = timeout_ms; return { data = 1 }, nil, "event" end }
    local stream = Client.new(make_backend({ watch_open = function() return watch_handle end })):watch("k")
    stream:next_event()
    assert_eq(seen, -1)
    stream:next_event(250)
    assert_eq(seen, 250)
  end)

  test("WatchStream:next_event returns nil, a timeout Error when the wait runs out", function()
    local watch_handle = { next_event = function() return nil, nil, "timeout" end }
    local stream = Client.new(make_backend({ watch_open = function() return watch_handle end })):watch("k")
    local ev, err = stream:next_event(10)
    assert_nil(ev)
    assert_not_nil(err, "a timeout is not the end of the stream")
    assert_eq(err.kind, "timeout")
  end)

  test("WatchStream:next_event returns nil (no error) once cancelled", function()
    local watch_handle = { next_event = function() return nil, nil, "cancelled" end }
    local stream = Client.new(make_backend({ watch_open = function() return watch_handle end })):watch("k")
    local ev, err = stream:next_event()
    assert_nil(ev)
    assert_nil(err)
  end)

  test("WatchStream:cancel and close answer true", function()
    local watch_handle = { next_event = function() return nil, nil, "eof" end, cancel = function() end, close = function() end }
    local stream = Client.new(make_backend({ watch_open = function() return watch_handle end })):watch("k")
    assert_eq(stream:cancel(), true)
    assert_eq(stream:close(), true)
  end)

  test("WatchStream:each raises the Error a failing stream returns, rather than ending quietly", function()
    local Error = require("beachcomber.error")
    local watch_handle = { next_event = function() return nil, Error.new("io_error", "gone"), "error" end }
    local stream = Client.new(make_backend({ watch_open = function() return watch_handle end })):watch("k")
    local ok, err = pcall(function() for _ in stream:each() do end end)
    assert_eq(ok, false)
    assert_eq(err.kind, "io_error")
  end)

  test("WatchStream:next_event returns nil, Error on outcome=error", function()
    local Error = require("beachcomber.error")
    local watch_handle = {
      next_event = function() return nil, Error.new("server_error", "watch closed"), "error" end,
    }
    local backend = make_backend({ watch_open = function() return watch_handle end })
    local stream = Client.new(backend):watch("k")
    local ev, err = stream:next_event()
    assert_nil(ev)
    assert_not_nil(err)
  end)

  test("WatchStream:next_event returns nil (no error) on outcome=eof", function()
    local watch_handle = { next_event = function() return nil, nil, "eof" end }
    local backend = make_backend({ watch_open = function() return watch_handle end })
    local stream = Client.new(backend):watch("k")
    local ev, err = stream:next_event()
    assert_nil(ev)
    assert_nil(err)
  end)

  test("WatchStream:each iterates events until eof", function()
    local calls = 0
    local watch_handle = {
      next_event = function()
        calls = calls + 1
        if calls <= 2 then return { data = calls }, nil, "event" end
        return nil, nil, "eof"
      end,
    }
    local backend = make_backend({ watch_open = function() return watch_handle end })
    local stream = Client.new(backend):watch("k")
    local collected = {}
    for ev in stream:each() do collected[#collected + 1] = ev.data end
    assert_eq(#collected, 2)
    assert_eq(collected[1], 1)
    assert_eq(collected[2], 2)
  end)

  test("watch returns Error.unsupported when the backend omits watch_open", function()
    local stream, err = Client.new(make_backend({})):watch("k")
    assert_nil(stream)
    assert_eq(err.kind, "unsupported")
  end)

  suite("Client:io")

  test("io hands the backend the input as JSON text, the cwd and the options", function()
    local seen
    local backend = make_backend({
      io = function(_, put_key, get_key, input, cwd, _, options)
        seen = { put_key, get_key, input, cwd, options.ttl, options.persist }
        return { ok = true, data = 5 }
      end,
    })
    local v, err = Client.new(backend):io("sess.{id}", "view.n", { id = "a" }, { cwd = "/x", ttl = "1h", persist = true })
    assert_nil(err)
    assert_eq(v, 5)
    assert_eq(seen[1], "sess.{id}")
    assert_eq(seen[3], '{"id":"a"}')
    assert_eq(seen[4], "/x")
    assert_eq(seen[5], "1h")
    assert_eq(seen[6], true)
  end)

  test("io takes JSON text as it is, and a session's io is the handle's", function()
    local got
    local handle = { io = function(_, _, _, input) got = input; return { ok = true } end, close = function() end }
    local backend = make_backend({ session_open = function() return handle end })
    local s = Client.new(backend):session()
    assert_nil((s:io("p", "k", "nope")))
    assert_eq(got, "nope")
  end)
end
