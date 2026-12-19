# beachcomber PHP SDK

PHP client for the [beachcomber](https://github.com/NavistAu/beachcomber) (`comb`) shell-state daemon.

A binding over the beachcomber C ABI (`libbeachcomber.{so,dylib}`), not a hand-rolled wire-protocol client:
PHP's bundled `ext-ffi` gives direct native FFI access (~0.3 ms/call) whenever enabled (CLI by default, or PHP-FPM with `ffi.enable=true` or OPcache preload). When `ext-ffi` is unavailable or blocked by `ffi.enable`, the SDK falls back to shelling out to `comb` (~5 ms/call — a documented slow tier, never a silent recovery from a broken library install). Call `$client->transport()` to inspect which tier is active.

Follows the SDK API table in [`docs/sdk-api.md`](../../docs/sdk-api.md) in PSR-12 camelCase with PHP 8 named arguments, verified against [`sdks/api.json`](../api.json) and [`sdks/discovery.json`](../discovery.json).

## Requirements

- PHP 8.2+ (tested on 8.3–8.6)
- Zero third-party runtime dependencies
- A running `comb` daemon (or `autostart: true`, the default)
- `libbeachcomber.{so,dylib}` for the `ffi` transport, or `comb` on `$PATH` for the `subprocess` fallback

## Installation

```sh
composer require beachcomber/libbeachcomber
```

## Quick Start

```php
<?php

use Beachcomber\Client;

$client = new Client();
echo $client->transport(), PHP_EOL; // "ffi" or "subprocess"

// Read a single field (returns bare value, or null on a miss)
$branch = $client->get('git.branch', cwd: '/path/to/repo');

// Read a full provider (returns associative array)
$git = $client->get('git', cwd: '/path/to/repo');

// Store and remove static values
$client->put('myapp.status', ['ok' => true], ttl: '5m', persist: true);
$client->put('myapp.status', null);

// Evaluate an ad-hoc template
$label = $client->eval('{{ git.branch }}', cwd: '/path/to/repo');

// Persistent session
$session = $client->session();
try {
    $session->setContext('/path/to/repo');
    $branch = $session->get('git.branch');
    $dirty  = $session->get('git.dirty');
} finally {
    $session->close();
}

// Watch stream (implements \Iterator)
$stream = $client->watch('git.branch', cwd: '/path/to/repo');
foreach ($stream as $event) {
    echo $event->data ?? '(miss)', PHP_EOL;
}
$stream->close();
```

## PHP-FPM & OPcache Preloading

In PHP CLI, `ffi.enable=preload` (the PHP default) allows `FFI::cdef()` out of the box. Under PHP-FPM, you have three options:

1. **OPcache preload (recommended for FPM):** Call `FFI::load(__DIR__ . '/vendor/beachcomber/libbeachcomber/resources/beachcomber-ffi.h');` in your `opcache.preload` script. The SDK automatically picks up `FFI::scope('beachcomber')`.
2. **Enable FFI globally:** Set `ffi.enable=true` in `php.ini`.
3. **Subprocess fallback:** With no FFI configuration, the SDK automatically uses the `subprocess` transport (`$client->transport() === 'subprocess'`). Over `subprocess`, `hello()`, `introspect()`, and `connectTimeoutMs` throw `Beachcomber\Exception\UnsupportedError`; all other operations (`get`, `eval`, `put`, `io`, `refresh`, `status`, `watch`, `session`) work.

## Development & Tests

```sh
composer install
COMB_BIN=../../target/debug/comb BEACHCOMBER_LIB=../../target/debug/libbeachcomber.dylib vendor/bin/phpunit
COMB_BIN=../../target/debug/comb BEACHCOMBER_LIB=../../target/debug/libbeachcomber.dylib php conformance_runner.php
```
