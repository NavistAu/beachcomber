--- Backend implementing the beachcomber.client backend interface over
--- LuaJIT's `ffi`, calling straight into libbeachcomber's C ABI.
--
-- Every op mirrors a `bc_*` C function: encode arguments, call, decode the
-- `char *` JSON envelope, free it via `bc_string_free` (never `bc_version`),
-- and return a canonical response table `{ok, data, error={kind,message}}`.
--
-- See beachcomber.ffi for library discovery/loading/symbol verification.

local ffi = require("ffi")
local ffi_loader = require("beachcomber.ffi")
local json = require("beachcomber.json")
local Error = require("beachcomber.error")

local Backend = {}
Backend.__index = Backend

--- Decode a `char *` envelope pointer into a canonical response table,
-- freeing the string (this crate's convention: every returned `char *`
-- must be freed via `bc_string_free`; `bc_version()`'s return is the sole
-- exception and is never routed through here).
local function decode(C, ptr)
  if ptr == nil then
    return { ok = false, error = { kind = "io_error", message = "NULL returned from library call" } }
  end
  local s = ffi.string(ptr)
  C.bc_string_free(ptr)
  local resp = json.decode(s)
  if type(resp) ~= "table" then
    return { ok = false, error = { kind = "parse_error", message = "malformed envelope: " .. tostring(s) } }
  end
  return resp
end

--- put/refresh/status/introspect/hello-shaped result: `{data:...}`
-- on ok. Deliberately does NOT collapse json.NULL — none of these ops
-- encode a "miss" as a literal null the way bc_get/bc_eval/bc_watch_next do
-- (see unwrap_value below), so their `data` stays whatever it decoded to; an
-- op that ever grows that convention should route through its own unwrap
-- function instead of this one.
local function plain(env)
  if not env.ok then
    return { ok = false, error = env.error }
  end
  return { ok = true, data = env.data }
end

--- bc_get/bc_session_get/bc_eval-shaped result: the value itself at
-- top-level `data`, where a miss (a `bc_get` of an address nothing is stored
-- at) is a literal `"data":null`. The daemon has no way to store a genuine
-- null (see beachcomber.json's M.NULL doc comment), so that null can only
-- mean "no value": collapse it to Lua nil, the miss the Client documents.
-- bc_eval shares the unwrap so the ops agree on a top-level null (a
-- template rendering none is absent, the same nil); a null nested inside a
-- rendered object stays json.NULL like any other decoded value.
local function unwrap_value(env)
  if not env.ok then
    return { ok = false, error = env.error }
  end
  local data = env.data
  if data == json.NULL then data = nil end
  return { ok = true, data = data }
end

local M = {}

--- The keys of bc_client_new's options_json: the ABI's own, passed through.
local CLIENT_OPTIONS = { "socket_path", "timeout_ms", "connect_timeout_ms", "autostart", "exec" }

--- The `options_json` bc_client_new takes for `opts`: each option the caller
-- gave, under the ABI's spelling, and nothing else — no key for an option
-- left out, so the library's own default applies (this SDK has none). nil
-- (no options at all) when none was given.
-- @param opts table
-- @return string|nil
function M.options_json(opts)
  local options = {}
  for _, key in ipairs(CLIENT_OPTIONS) do
    if opts[key] ~= nil then options[key] = opts[key] end
  end
  if next(options) == nil then return nil end
  return json.encode(options)
end

--- @param opts table?  opts.socket_path / opts.timeout_ms /
--                       opts.connect_timeout_ms / opts.autostart / opts.exec
--                       forwarded into bc_client_new's options_json as given;
--                       opts.library_path overrides ffi library discovery.
-- @return Backend, or nil, Error
function M.new(opts)
  opts = opts or {}
  local loaded, err = ffi_loader.load({ library_path = opts.library_path })
  if not loaded then
    return nil, err
  end
  local C = loaded.lib

  local client_ptr = C.bc_client_new(M.options_json(opts))
  ffi.gc(client_ptr, C.bc_client_free)

  return setmetatable({
    _C = C,
    _client = client_ptr,
    _version = loaded.version,
    _closed = false,
  }, Backend)
end

function Backend:name()
  return "ffi"
end

function Backend:version()
  return self._version
end

--- `bc_get`'s `options_json`: the options the caller gave, `force` when it
-- is set and `wait` as given; none at all is NULL.
local function options_json_of(options)
  options = options or {}
  local given = {}
  if options.force then given.force = true end
  if options.wait ~= nil then given.wait = options.wait end
  -- bc_io only: the put's ttl and persist.
  if options.ttl ~= nil then given.ttl = options.ttl end
  if options.persist then given.persist = true end
  if next(given) == nil then return nil end
  return json.encode(given)
end

--- `env_vars` nil is a NULL `env_json`: the library renders with the calling
-- process's environment, as the ABI documents.
local function env_json_of(env_vars)
  if env_vars == nil then return nil end
  return json.encode(env_vars)
end

function Backend:get(key, cwd, env_vars, options)
  local ptr = self._C.bc_get(self._client, key, cwd, env_json_of(env_vars), options_json_of(options))
  return unwrap_value(decode(self._C, ptr))
end

--- bc_io: `input` is JSON text; `options` are get's and the put's ttl and persist.
function Backend:io(put_key, get_key, input, cwd, env_vars, options)
  local ptr = self._C.bc_io(self._client, put_key, get_key, input, cwd, env_json_of(env_vars), options_json_of(options))
  return unwrap_value(decode(self._C, ptr))
end

function Backend:put(key, data, ttl, path, persist)
  local json_data, enc_err = json.encode(data)
  if not json_data then
    return { ok = false, error = { kind = "parse_error", message = "json encode error: " .. tostring(enc_err) } }
  end
  local ptr = self._C.bc_put(self._client, key, json_data, ttl, path, persist and true or false)
  return plain(decode(self._C, ptr))
end

function Backend:refresh(key, path)
  local ptr = self._C.bc_refresh(self._client, key, path)
  return plain(decode(self._C, ptr))
end

function Backend:status()
  local ptr = self._C.bc_status(self._client)
  return plain(decode(self._C, ptr))
end

function Backend:introspect(subject, duration_secs)
  local options_json = duration_secs and json.encode({ duration_secs = duration_secs }) or nil
  local ptr = self._C.bc_introspect(self._client, subject, options_json)
  return plain(decode(self._C, ptr))
end

function Backend:hello()
  local ptr = self._C.bc_hello(self._client)
  return plain(decode(self._C, ptr))
end

function Backend:eval(template_str, cwd, env_vars)
  local ptr = self._C.bc_eval(self._client, template_str, cwd, env_json_of(env_vars))
  return unwrap_value(decode(self._C, ptr))
end

-- ── Session: a persistent connection with a directory of its own ──
-- beachcomber.client's Session wraps this handle into the table's surface.

local Session = {}
Session.__index = Session

function Backend:session_open()
  local sptr = self._C.bc_session_open(self._client)
  ffi.gc(sptr, self._C.bc_session_close)
  return setmetatable({ _C = self._C, _s = sptr }, Session)
end

--- bc_session_get: Backend:get on this session's connection. A nil `cwd`
-- is the session's directory (set_context) when it has one, else the
-- global entry.
function Session:get(key, cwd, env_vars, options)
  local ptr = self._C.bc_session_get(self._s, key, cwd, env_json_of(env_vars), options_json_of(options))
  return unwrap_value(decode(self._C, ptr))
end

function Session:io(put_key, get_key, input, cwd, env_vars, options)
  local ptr = self._C.bc_session_io(self._s, put_key, get_key, input, cwd, env_json_of(env_vars), options_json_of(options))
  return unwrap_value(decode(self._C, ptr))
end

function Session:put(key, data, ttl, path, persist)
  local json_data, enc_err = json.encode(data)
  if not json_data then
    return nil, Error.new("parse_error", "json encode error: " .. tostring(enc_err), self._version)
  end
  local ptr = self._C.bc_session_put(self._s, key, json_data, ttl, path, persist and true or false)
  return plain(decode(self._C, ptr))
end

function Session:refresh(key, path)
  local ptr = self._C.bc_session_refresh(self._s, key, path)
  return plain(decode(self._C, ptr))
end

function Session:set_context(path)
  local ptr = self._C.bc_session_set_context(self._s, path)
  return plain(decode(self._C, ptr))
end

function Session:close()
  if self._s ~= nil then
    ffi.gc(self._s, nil)
    self._C.bc_session_close(self._s)
    self._s = nil
  end
end

-- ── Watch ───────────────────────────────────────────────────────────────

local Watch = {}
Watch.__index = Watch

--- A NULL `cwd` watches the global entry and a nil `env_vars` is no
-- environment, as for Backend:get.
function Backend:watch_open(key, cwd, env_vars)
  local wptr = self._C.bc_watch_open(self._client, key, cwd, env_json_of(env_vars))
  if wptr == nil then
    return nil, Error.new("io_error", "bc_watch_open returned NULL (allocation failure)", self._version)
  end
  ffi.gc(wptr, self._C.bc_watch_free)
  return setmetatable({ _C = self._C, _w = wptr, _version = self._version }, Watch)
end

--- @param timeout_ms number?  -1 (default) blocks indefinitely, 0 polls, >0 waits that long.
--- @return event_table_or_nil, Error_or_nil, outcome_string ("event"|"timeout"|"eof"|"cancelled"|"error")
-- The event's `data` is the resolved value — what `comb get` would print for
-- the watched key — or nil when nothing is stored there.
function Watch:next_event(timeout_ms)
  timeout_ms = timeout_ms or -1
  local ptr = self._C.bc_watch_next(self._w, timeout_ms)
  local env = decode(self._C, ptr)
  if not env.ok then
    return nil, Error.from(env.error, self._version), "error"
  end
  if env.outcome == "event" then
    local data = env.data
    if data == json.NULL then data = nil end -- see unwrap_value's comment above
    return { data = data }, nil, "event"
  end
  return nil, nil, env.outcome
end

function Watch:cancel()
  self._C.bc_watch_cancel(self._w)
end

function Watch:close()
  if self._w ~= nil then
    ffi.gc(self._w, nil)
    self._C.bc_watch_free(self._w)
    self._w = nil
  end
end

-- ── Lifecycle ───────────────────────────────────────────────────────────

function Backend:close()
  if not self._closed and self._client ~= nil then
    ffi.gc(self._client, nil)
    self._C.bc_client_free(self._client)
    self._client = nil
    self._closed = true
  end
end

return M
