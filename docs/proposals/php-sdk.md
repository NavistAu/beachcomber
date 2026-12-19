# PHP SDK (`sdks/php`) — Design Specification

**Date:** 2026-12-19  
**Status:** Draft  
**Package:** `beachcomber/libbeachcomber` (Packagist)  
**Namespace:** `Beachcomber\`  
**PHP Version Floor:** `>=8.2` (CI tested on active branches `8.3`, `8.4`, `8.5`)  
**Distribution:** Read-only mirror repo `NavistAu/beachcomber-php`, synced from `sdks/php` on release.

---

## 1. Goals & Non-Goals

### Goals
- Ship an idiomatic, zero-dependency PHP SDK under `sdks/php/` conforming 100% to [`docs/sdk-api.md`](../sdk-api.md), [`sdks/api.json`](../../sdks/api.json), [`sdks/discovery.json`](../../sdks/discovery.json), and `tests/conformance/`.
- **No custom PHP `.so` extension.** Bind `libbeachcomber.{so,dylib}` directly via PHP's bundled `ext-ffi` (`FFI::cdef` / `FFI::scope`), matching the C-ABI architecture of Python, Ruby, Go, Node, and Lua.
- **Tiered transport (`ffi` + `subprocess`):** Mirror the Node and Lua SDKs (`tiered_client` in `sdks/api.json`) so PHP CLI and FFI-enabled FPM run at native speed (~0.3 ms/call) while stock PHP-FPM / restricted environments where `ext-ffi` is unavailable or disabled fall back cleanly to spawning `comb` (~5 ms/call).
- **Clean monorepo packaging:** Publish to Packagist via an automated read-only split repo (`NavistAu/beachcomber-php`) so Composer installs only the PHP files without touching `.gitattributes` or breaking GitHub's source tarballs used by AUR/RPM.

### Non-Goals
- No compiled Zend/PECL `.so` extension.
- No hand-rolled Unix socket wire-protocol client in PHP (template rendering lives in `libbeachcomber::resolve`).
- No framework-specific bundles (Laravel/Symfony adapters are out of scope).

---

## 2. Package & Directory Layout

```text
sdks/php/
├── composer.json
├── phpunit.xml.dist
├── README.md
├── conformance_runner.php
├── resources/
│   └── beachcomber-ffi.h         # Optional OPcache preload header (FFI_SCOPE "beachcomber")
├── src/
│   ├── Client.php                # Public Client (facade over Transport)
│   ├── Session.php               # Public Session
│   ├── WatchStream.php           # Public WatchStream (implements \Iterator)
│   ├── Discovery.php             # libbeachcomber.{dylib,so} candidate resolution
│   ├── Envelope.php              # JSON envelope decoding + error mapping
│   ├── Parse.php                 # JSON -> typed DTO hydration
│   ├── Transport/
│   │   ├── TransportInterface.php
│   │   ├── TransportSelector.php # Decides ffi vs subprocess at construction time
│   │   ├── FfiTransport.php      # ext-ffi binding to libbeachcomber.{so,dylib}
│   │   ├── FfiSession.php
│   │   ├── FfiWatchStream.php
│   │   ├── SubprocessTransport.php # proc_open('comb ...') fallback
│   │   ├── SubprocessSession.php
│   │   └── SubprocessWatchStream.php
│   ├── Types/
│   │   ├── CacheRow.php
│   │   ├── HelloInfo.php
│   │   ├── DaemonHealth.php
│   │   ├── ReaperStatus.php
│   │   ├── Verdict.php
│   │   ├── IntrospectResponse.php
│   │   └── WatchEvent.php
│   └── Exception/
│       ├── CombError.php         # Base exception (extends \RuntimeException)
│       ├── DaemonNotRunningError.php
│       ├── ConnectionFailedError.php
│       ├── IoError.php
│       ├── ParseError.php
│       ├── ServerError.php
│       ├── TimeoutError.php
│       ├── ProtocolMismatchError.php
│       ├── BusyError.php
│       ├── PanicError.php
│       ├── LibraryNotFoundError.php
│       ├── LibrarySymbolError.php
│       └── UnsupportedError.php
└── tests/
    ├── ApiSurfaceTest.php        # Reflection check against sdks/api.json
    ├── DiscoveryTest.php         # Fixture runner for sdks/discovery.json
    ├── ClientOptionsTest.php
    ├── ClosedHandleTest.php
    ├── ExceptionsTest.php
    ├── SubprocessTransportTest.php
    └── IntegrationTest.php       # Live daemon tests (both ffi and subprocess tiers)
```

### `composer.json`
- `"name": "beachcomber/libbeachcomber"`
- `"license": "MIT"`
- `"require": { "php": ">=8.2" }` (zero third-party runtime dependencies)
- `"suggest": { "ext-ffi": "Enables direct native C-ABI transport (~0.3ms/call instead of comb subprocess fallback)" }`
- `"require-dev": { "phpunit/phpunit": "^11.0 || ^12.0" }`
- `"autoload": { "psr-4": { "Beachcomber\\": "src/" } }`
- `"autoload-dev": { "psr-4": { "Beachcomber\\Tests\\": "tests/" } }`

---

## 3. Public API Surface

Follows [`docs/sdk-api.md`](../sdk-api.md) in PHP PSR-12 **camelCase** for methods, parameters, and DTO properties, using PHP 8 named arguments for all optional parameters.

### `Beachcomber\Client`

```php
final class Client
{
    public function __construct(
        ?string $socketPath = null,
        ?int $timeoutMs = null,
        ?int $connectTimeoutMs = null,
        ?bool $autostart = null,
        ?bool $exec = null,
    );

    /** @return 'ffi'|'subprocess' */
    public function transport(): string;

    /** @param array<string, string>|null $env */
    public function get(
        string $key,
        ?string $cwd = null,
        ?array $env = null,
        ?bool $force = null,
        ?string $wait = null,
    ): mixed;

    /** @param array<string, string>|null $env */
    public function eval(
        string $template,
        ?string $cwd = null,
        ?array $env = null,
    ): mixed;

    /** @param array<string, string>|null $env */
    public function watch(
        string $key,
        ?string $cwd = null,
        ?array $env = null,
    ): WatchStream;

    public function put(
        string $key,
        mixed $data,
        ?string $ttl = null,
        ?string $path = null,
        ?bool $persist = null,
    ): void;

    /** @param array<string, string>|null $env */
    public function io(
        string $putKey,
        string $getKey,
        mixed $input,
        ?string $cwd = null,
        ?array $env = null,
        ?bool $force = null,
        ?string $wait = null,
        ?string $ttl = null,
        ?bool $persist = null,
    ): mixed;

    public function refresh(string $key, ?string $path = null): void;

    /** @return list<CacheRow> */
    public function status(): array;

    public function hello(): HelloInfo;

    public function introspect(string $subject, ?int $durationSecs = null): IntrospectResponse;

    public function session(): Session;

    public function close(): void;
}
```

### `Beachcomber\Session`

```php
final class Session
{
    public function setContext(string $path): void;

    /** @param array<string, string>|null $env */
    public function get(
        string $key,
        ?string $cwd = null,
        ?array $env = null,
        ?bool $force = null,
        ?string $wait = null,
    ): mixed;

    public function put(
        string $key,
        mixed $data,
        ?string $ttl = null,
        ?string $path = null,
        ?bool $persist = null,
    ): void;

    /** @param array<string, string>|null $env */
    public function io(
        string $putKey,
        string $getKey,
        mixed $input,
        ?string $cwd = null,
        ?array $env = null,
        ?bool $force = null,
        ?string $wait = null,
        ?string $ttl = null,
        ?bool $persist = null,
    ): mixed;

    public function refresh(string $key, ?string $path = null): void;

    public function close(): void;
}
```

### `Beachcomber\WatchStream`

```php
/** @implements \Iterator<int, WatchEvent> */
final class WatchStream implements \Iterator
{
    public function nextEvent(?int $timeoutMs = null): ?WatchEvent;
    public function cancel(): void;
    public function close(): void;
}
```

- Iterating with `foreach ($stream as $event)` calls `nextEvent()` until `null` (end of stream).
- Because PHP is single-threaded, `cancel()` is invoked between timed `nextEvent($timeoutMs)` calls or from a signal handler (`pcntl_signal`), rather than concurrently from a second thread.

### Value & Handle Semantics
- **Options pass-through:** Only non-`null` options are serialized into `options_json` and passed to `bc_client_new` / `bc_get` / `bc_io` / `bc_introspect`. The SDK defines no defaults of its own.
- **JSON decoding:** `json_decode($json, associative: true, flags: JSON_THROW_ON_ERROR)`. JSON objects become PHP associative arrays; `null` represents a miss.
- **Closed handles:** `close()` is idempotent and called from `__destruct()` as a leak safety net. Calls on a closed `Client` or `Session` raise `IoError` (`the client is closed` / `the session is closed`) before reaching the transport. On a closed `WatchStream`, `nextEvent()` returns `null` and `cancel()` is a no-op.

### Typed DTOs (`readonly class`, PHP 8.2+)
All field names match `sdks/api.json` converted to camelCase:
- `CacheRow`: `provider`, `path`, `source`, `field`, `value`, `ageMs`, `kind`, `pollIntervalSecs`, `pollCount`, `pollsElapsed`, `nextPollInSecs`, `failure`
- `HelloInfo`: `protocolVersion`, `daemonVersion`
- `DaemonHealth`: `pid`, `version`, `uptimeSecs`, `socketPath`, `configPath`, `requestsTotal`, `inFlight`, `activeWatchers`, `cacheEntries`, `watchBackend`, `reaper`, `verdicts`
- `ReaperStatus`: `armed`, `visibility`, `sweeps`, `reaped`, `killDenied`
- `Verdict`: `level`, `message`
- `IntrospectResponse`: `subject`, `daemon`, `other`
- `WatchEvent`: `data`

### Exceptions (`Beachcomber\Exception\*`)
- `CombError extends \RuntimeException` with `public readonly string $kind` and `public readonly ?string $libraryVersion`.
- One concrete subclass per slug in `sdks/api.json`: `DaemonNotRunningError`, `ConnectionFailedError`, `IoError`, `ParseError`, `ServerError`, `TimeoutError`, `ProtocolMismatchError`, `BusyError`, `PanicError`, `LibraryNotFoundError`, `LibrarySymbolError`, `UnsupportedError`.

---

## 4. Transport Architecture

### 4.1 Transport Selection (`TransportSelector`)
Checked once at `Client` construction:

1. **Can FFI run in this runtime?**
   - Check `extension_loaded('ffi')`.
   - If an OPcache-preloaded scope exists (`FFI::scope('beachcomber')` succeeds), use **`ffi`** immediately (enables zero-config FFI under PHP-FPM with `ffi.enable=preload`).
   - Otherwise check `ini_get('ffi.enable')`:
     - `'1'` / `'true'` (any SAPI) → **`ffi`**
     - `'preload'` and `PHP_SAPI === 'cli'` (or `'phpdbg'`) → **`ffi`**
     - Otherwise (e.g., `ext-ffi` not loaded, `ffi.enable=false`, or `ffi.enable=preload` under PHP-FPM without preload) → **`subprocess`**.
2. **Loud failure invariant (matches Node & Lua):**
   - Fallback to `subprocess` happens **only** when `ext-ffi` is unavailable or disabled by SAPI policy.
   - If FFI *is* available, failing to find or load `libbeachcomber.{so,dylib}` raises `LibraryNotFoundError` (listing every candidate tried and why each failed)—it **never** silently downgrades to `subprocess`.
   - For testing, an internal/env override (e.g. `BEACHCOMBER_PHP_TRANSPORT=subprocess`) allows CI and `IntegrationTest` to exercise both tiers under CLI PHP.

### 4.2 FFI Transport (`FfiTransport`)
- **Library discovery (`Discovery.php`):** Implements [`sdks/discovery.json`](../../sdks/discovery.json) verbatim:
  1. `$BEACHCOMBER_LIB` (if set and non-empty — sole candidate).
  2. `<dirname(realpath($comb))>/../lib/libbeachcomber.{dylib,so}` for the first executable `comb` on `$PATH` (skipping non-executable files).
  3. Bare `libbeachcomber.{dylib,so}` (system dynamic loader).
- **C declarations:** Embeds the minimal 22-function C declaration subset of [`libbeachcomber-ffi/include/beachcomber.h`](../../libbeachcomber-ffi/include/beachcomber.h) passed to `FFI::cdef($decls, $candidate)`.
- **Memory safety:** Every `char*`-returning `bc_*` call (except `bc_version()`, which returns a static string) is wrapped in a helper:
  ```php
  $ptr = $ffi->bc_get(...);
  try {
      $json = FFI::string($ptr);
  } finally {
      $ffi->bc_string_free($ptr);
  }
  ```
- **OPcache preload helper (`resources/beachcomber-ffi.h`):** Ships a header with `#define FFI_SCOPE "beachcomber"` and `#define FFI_LIB "libbeachcomber.so"` (documented in `README.md`) so PHP-FPM users who prefer `ffi.enable=preload` can call `FFI::load(...)` in their preload script.

### 4.3 Subprocess Transport (`SubprocessTransport`)
Mirrors [`sdks/node/src/subprocess_transport.ts`](../../sdks/node/src/subprocess_transport.ts):
- Resolves `comb` from `$PATH` (or `$COMB_BIN` if set for tests).
- Spawns `comb` via `proc_open($argv, $descriptors, $pipes, $cwd, $env)` with array `$argv` (no shell interpolation, injection-safe).
- **Environment fidelity:**
  - When caller passes `$env`, the child receives that exact map (plus `BEACHCOMBER_SOCKET` set to the resolved socket path so the map cannot redirect to a different daemon); when omitted, inherits the current process environment.
  - Passes `--socket <path>` when configured, `--color never` if `NO_COLOR` is non-empty in the effective env else `--color always`, and `--no-exec` unless `exec: true`.
- **Timeout enforcement:** Non-blocking pipe reads via `stream_select()` bounded by `timeoutMs` (+ `wait` duration when specified; unbounded for `wait: 'forever'`). On timeout, terminates the child (`proc_terminate`) and throws `TimeoutError`.
- **Watch over subprocess (`SubprocessWatchStream`):**
  - Spawns `comb watch <key> -f json` with non-blocking stdout pipe.
  - `nextEvent(?int $timeoutMs)` uses `stream_select()` on stdout to honour `timeoutMs` (blocking, polling `0`, or timed `>0`), decoding NDJSON frames into `WatchEvent`.
  - `cancel()` / `close()` terminates the child process and closes pipes.
- **Sessions over subprocess (`SubprocessSession`):** Retains its own `$contextPath` and passes `--path` on each spawned command.
- **Capability ceiling (`UnsupportedError`):**
  - `connectTimeoutMs` client option → `UnsupportedError` (`comb` has no flag for it).
  - `hello()` and `introspect()` → `UnsupportedError` (no CLI surface), matching Node and Lua.
  - `get`, `eval`, `put`, `io`, `refresh`, `status`, `watch`, and `session` all work over `subprocess`.

---

## 5. Testing & Conformance

1. **Unit & Contract Tests (`phpunit`):**
   - `ApiSurfaceTest`: Reads `sdks/api.json` and uses `ReflectionClass` to assert every `Client`, `Session`, `WatchStream`, `tiered_client` (`transport`), DTO field, and `error_kinds` exception class matches the contract.
   - `DiscoveryTest`: Executes every case in `sdks/discovery.json` in fresh temp directories (executables, non-executables, symlinks, `$PATH`, `$BEACHCOMBER_LIB`).
   - `ClientOptionsTest`, `ClosedHandleTest`, `ExceptionsTest`, `SubprocessTransportTest`.
2. **Integration Tests (`IntegrationTest`):**
   - Spawns a real `comb` daemon on a temporary socket and runs end-to-end tests against **both** `ffi` and `subprocess` transports.
3. **Cross-SDK Conformance Runner (`sdks/php/conformance_runner.php`):**
   - Same CLI contract as the other SDK runners:
     ```sh
     COMB_BIN=/path/to/comb php sdks/php/conformance_runner.php
     ```
   - Drives all fixtures in `tests/conformance/`, validating typed SDK objects (`DaemonHealth`, `CacheRow`, `HelloInfo`, `WatchEvent`, `CombError` subclasses).

---

## 6. CI, Packaging & Release Wiring

### 6.1 CI (`.github/workflows/ci.yml`)
Add a `test-php` job (parallel with `test-python`, `test-node`, `test-ruby`, `test-go`, `test-lua`, `test-c`):
- Uses `shivammathur/setup-php@v2` with PHP `8.4` (and optional matrix `8.3`, `8.4`, `8.5`) with `ffi` enabled (`ini-values: ffi.enable=true`).
- Runs:
  1. `composer install --no-interaction`
  2. `vendor/bin/phpunit` (with `BEACHCOMBER_LIB` pointing to `target/debug/libbeachcomber.{so,dylib}` and `COMB_BIN` pointing to `target/debug/comb`)
  3. `COMB_BIN=... php conformance_runner.php` (both FFI and subprocess modes)

### 6.2 Mirror Repository & Packagist (`NavistAu/beachcomber-php`)
- Create a dedicated, read-only public GitHub repo: `NavistAu/beachcomber-php` (issues/PRs disabled, README pointing to `NavistAu/beachcomber`).
- Register `NavistAu/beachcomber-php` once on Packagist as `beachcomber/libbeachcomber` with the Packagist GitHub webhook enabled.
- Add a `publish-packagist` job to [`.github/workflows/release.yml`](../../.github/workflows/release.yml):
  - Runs after `gate` / tag creation.
  - Extracts `sdks/php` history via `git subtree split --prefix=sdks/php -b php-release` (or `splitsh-lite`).
  - Pushes `php-release` to `NavistAu/beachcomber-php`'s `main` branch and pushes tag `vX.Y.Z` (using a fine-grained deploy key or scoped PAT stored as a repo secret).
  - Packagist automatically indexes `vX.Y.Z` via webhook (idempotent if the tag already exists).

### 6.3 Other Repo Touchpoints
- [`docs/sdk-api.md`](../sdk-api.md): Add PHP column/row to the Errors table and Language conventions table; list PHP alongside Node and Lua in `sdks/api.json`'s `tiered_client` description.
- [`docs/releasing.md`](../releasing.md): Document the `publish-packagist` mirror push step and required secret/deploy key.
- [`xtask/src/main.rs`](../../xtask/src/main.rs): Composer derives package versions from git tags (`vX.Y.Z`), so no version field is needed in `composer.json` (no `set-version` touchpoint required unless a constant `VERSION` is added).
- [`CLAUDE.md`](../../CLAUDE.md): Mention `php` in the `sdks/` list.

---

## 7. Implementation Order

1. **Scaffold `sdks/php/`:** `composer.json`, `phpunit.xml.dist`, `Exception/*`, `Types/*`, `Envelope.php`, `Parse.php`, `Discovery.php`.
2. **FFI transport:** `FfiTransport`, `FfiSession`, `FfiWatchStream`, `resources/beachcomber-ffi.h`.
3. **Subprocess transport:** `SubprocessTransport`, `SubprocessSession`, `SubprocessWatchStream`, `TransportSelector`.
4. **Public facade:** `Client`, `Session`, `WatchStream`.
5. **Tests & conformance:** PHPUnit suite (`ApiSurfaceTest`, `DiscoveryTest`, unit + integration tests) and `conformance_runner.php`.
6. **Docs & CI:** `sdks/php/README.md`, `docs/sdk-api.md`, `sdks/api.json`, `.github/workflows/ci.yml`.
7. **Release mirror:** Create `NavistAu/beachcomber-php`, register on Packagist, wire `publish-packagist` into `.github/workflows/release.yml`, update `docs/releasing.md`.
