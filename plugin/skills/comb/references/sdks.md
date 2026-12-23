# Beachcomber SDKs (`libbeachcomber`)

All official SDKs bind to the shared `libbeachcomber` C ABI (`libbeachcomber.{so,dylib}`) and implement the same operations, value shapes, and error kinds:
- `get(key, opts)` — returns the resolved value (same as `comb get`), `null`/`None`/`nil` on miss, or a map/dict for a whole provider. Supports facets like `aws:template.profile`, `git:comb.branch`, `tools:eval:live.prompt`, `git:stats.branch`.
- `put` / `io` / `refresh` / `eval` / `watch` / `status`
- `session()` — persistent socket connection with `set_context(cwd)` for multiple queries without per-call connect overhead.
- Common client options: `socket_path` (default `$BEACHCOMBER_SOCKET` or `/tmp/beachcomber-<uid>/sock`), `timeout_ms` (`250`), `connect_timeout_ms` (`1500`), `autostart` (`true`), `exec` (`false` — opt-in to allow client templates to call `_.exec()`).

## Python (`libbeachcomber`)

Uses stdlib `ctypes` (Python 3.9+, zero external dependencies).

```sh
pip install libbeachcomber   # or: uv add libbeachcomber
```

```python
import os
from libbeachcomber import Client

client = Client()  # or Client(socket_path="/tmp/comb.sock")

branch = client.get("git.branch", cwd="/path/to/repo")          # "main" or None
git = client.get("git", cwd="/path/to/repo")                    # dict
profile = client.get("aws.profile", cwd="/path/to/repo", env=dict(os.environ))
fresh = client.get("git.branch", cwd="/path/to/repo", force=True, wait="forever")
tpl = client.get("aws:template.profile")

client.refresh("git", path="/path/to/repo")

with client.session() as session:
    session.set_context("/path/to/repo")
    branch = session.get("git.branch")
    dirty = session.get("git.dirty")
```

## Node.js / TypeScript (`libbeachcomber`)

Uses `koffi` (optional peer dependency) for direct FFI (~0.3ms/call) with automatic fallback to shelling out to `comb` (~5ms/call). Node.js 18+.

```sh
npm install libbeachcomber
```

```typescript
import { Client } from 'libbeachcomber';

const client = new Client(); // or new Client({ socketPath, timeoutMs, exec: true })

const branch = await client.get('git.branch', { cwd: '/path/to/repo' }); // string | null
const git = await client.get('git', { cwd: '/path/to/repo' });           // object | null
const host = await client.get('hostname.short');                         // global entry
const workspace = await client.get('myapp.workspace', {
  cwd: '/path/to/repo',
  env: { MYAPP_ENV: 'prod' },
  force: false,
  wait: '50ms',
});

await client.put('myapp:template', { workspace: '{{ env.MYAPP_ENV or comb.myappcache.workspace }}' });
```

## Go (`github.com/NavistAu/beachcomber/sdks/go`)

Uses vendored `purego` (pure Go dynamic loading, no cgo). Go 1.21+.

```sh
go get github.com/NavistAu/beachcomber/sdks/go
```

```go
package main

import (
    "fmt"
    "log"

    beachcomber "github.com/NavistAu/beachcomber/sdks/go"
)

func main() {
    c, err := beachcomber.NewClient() // Options: WithSocketPath, WithTimeoutMs, WithExec
    if err != nil {
        log.Fatal(err)
    }
    defer c.Close()

    branch, err := c.Get("git.branch", "/path/to/repo", nil)
    if err != nil {
        log.Fatal(err)
    }
    if s, ok := branch.(string); ok {
        fmt.Println(s)
    }

    sess, err := c.Session()
    if err != nil {
        log.Fatal(err)
    }
    defer sess.Close()
    sess.SetContext("/path/to/repo")
    dirty, _ := sess.Get("git.dirty", "", nil)
    fmt.Println(dirty)
}
```

## Ruby (`libbeachcomber`)

Uses stdlib `fiddle` (Ruby 3.0+, zero external dependencies).

```sh
gem install libbeachcomber
```

```ruby
require 'beachcomber'

client = Beachcomber::Client.new # options: socket_path:, timeout_ms:, exec:

branch = client.get('git.branch', cwd: '/path/to/repo')  # "main" or nil
git = client.get('git', cwd: '/path/to/repo')            # Hash
client.get('aws.profile', cwd: '/path/to/repo', env: ENV.to_h)
client.get('git.branch', cwd: '/path/to/repo', force: true, wait: 'forever')
tpl = client.get('aws:template.profile')

client.session do |s|
  s.set_context('/path/to/repo')
  branch = s.get('git.branch')
  s.refresh('git')
end
```

## Lua / Neovim (`libbeachcomber`)

Uses `ffi` under LuaJIT/Neovim (~0.3ms/call) with automatic subprocess fallback under PUC Lua 5.1–5.4.

```sh
luarocks install --local libbeachcomber
```

```lua
local comb = require('beachcomber')

local client, err = comb.connect() -- or comb.connect({ socket_path = '/tmp/comb.sock' })
if not client then error('beachcomber: ' .. err) end

local branch = client:get('git.branch', { cwd = '/path/to/repo' })
local git = client:get('git', { cwd = '/path/to/repo' })
local tpl = client:get('git:template.branch')
client:refresh('git', { path = '/path/to/repo' })

local s = client:session()
s:set_context('/path/to/repo')
local branch2 = s:get('git.branch')
s:close()
client:close()
```

## PHP (`navistau/libbeachcomber`)

Pure-PHP tiered client using `ext-ffi` against `libbeachcomber` with automatic `comb` subprocess fallback for stock PHP-FPM. PHP 8.1+.

```sh
composer require navistau/libbeachcomber
```

```php
<?php
use Beachcomber\Client;

$client = new Client(); // or new Client(socketPath: '/tmp/comb.sock')

$branch = $client->get('git.branch', cwd: '/path/to/repo'); // string|null
$git = $client->get('git', cwd: '/path/to/repo');           // array|null
$client->refresh('git', path: '/path/to/repo');

$session = $client->session();
$session->setContext('/path/to/repo');
$dirty = $session->get('git.dirty');
$session->close();
```
