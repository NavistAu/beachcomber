<?php

declare(strict_types=1);

namespace Beachcomber;

use Beachcomber\Transport\FfiTransport;
use Beachcomber\Transport\SubprocessTransport;
use Beachcomber\Transport\TransportInterface;
use Beachcomber\Transport\TransportSelector;
use Beachcomber\Types\CacheRow;
use Beachcomber\Types\HelloInfo;
use Beachcomber\Types\IntrospectResponse;

/**
 * Client for the beachcomber (`comb`) shell-state daemon.
 *
 * Selects `ext-ffi` (~0.3ms/call) when available and permitted by `ffi.enable`,
 * falling back to spawning `comb` (~5ms/call) otherwise. Call `transport()` to
 * inspect which tier is active.
 */
final class Client
{
    private TransportInterface $transport;

    public function __construct(
        ?string $socketPath = null,
        ?int $timeoutMs = null,
        ?int $connectTimeoutMs = null,
        ?bool $autostart = null,
        ?bool $exec = null,
    ) {
        $options = [];
        if ($socketPath !== null) {
            $options['socket_path'] = $socketPath;
        }
        if ($timeoutMs !== null) {
            $options['timeout_ms'] = $timeoutMs;
        }
        if ($connectTimeoutMs !== null) {
            $options['connect_timeout_ms'] = $connectTimeoutMs;
        }
        if ($autostart !== null) {
            $options['autostart'] = $autostart;
        }
        if ($exec !== null) {
            $options['exec'] = $exec;
        }

        $selected = TransportSelector::select();
        $this->transport = $selected === 'ffi'
            ? new FfiTransport($options)
            : new SubprocessTransport($options);
    }

    public function __destruct()
    {
        $this->close();
    }

    /**
     * Which transport tier this client uses: `'ffi'` or `'subprocess'`.
     *
     * @return 'ffi'|'subprocess'
     */
    public function transport(): string
    {
        return $this->transport->name();
    }

    /**
     * Read the value `comb get` prints for `$key`, `$cwd`, and `$env`.
     * Returns `null` on a miss.
     *
     * @param array<string, string>|null $env
     */
    public function get(
        string $key,
        ?string $cwd = null,
        ?array $env = null,
        ?bool $force = null,
        ?string $wait = null,
    ): mixed {
        return $this->transport->get($key, $cwd, $env, $force, $wait);
    }

    /**
     * Render a template string that is stored nowhere (`comb eval`).
     * Returns `null` when it renders nothing.
     *
     * @param array<string, string>|null $env
     */
    public function eval(
        string $template,
        ?string $cwd = null,
        ?array $env = null,
    ): mixed {
        return $this->transport->eval($template, $cwd, $env);
    }

    /**
     * Open a watch stream yielding `WatchEvent` whenever `$key`'s resolved value changes.
     *
     * @param array<string, string>|null $env
     */
    public function watch(
        string $key,
        ?string $cwd = null,
        ?array $env = null,
    ): WatchStream {
        return new WatchStream($this->transport->watch($key, $cwd, $env));
    }

    /**
     * Store static data into the cache (`$data === null` removes the node).
     */
    public function put(
        string $key,
        mixed $data,
        ?string $ttl = null,
        ?string $path = null,
        ?bool $persist = null,
    ): void {
        $this->transport->put($key, $data, $ttl, $path, $persist);
    }

    /**
     * `comb io`: put `$input` at `$putKey`, then read `$getKey` on the same connection
     * with `$input` bound as `input` in templates.
     *
     * @param array<string, string>|null $env
     */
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
    ): mixed {
        return $this->transport->io($putKey, $getKey, $input, $cwd, $env, $force, $wait, $ttl, $persist);
    }

    /**
     * Re-execute the Sources `$key` demands.
     */
    public function refresh(string $key, ?string $path = null): void
    {
        $this->transport->refresh($key, $path);
    }

    /**
     * List all cache entries held by the daemon.
     *
     * @return list<CacheRow>
     */
    public function status(): array
    {
        return $this->transport->status();
    }

    /**
     * Query the daemon's protocol and build versions.
     */
    public function hello(): HelloInfo
    {
        return $this->transport->hello();
    }

    /**
     * Run an introspect query (`daemon`, `procs`, etc.).
     */
    public function introspect(string $subject, ?int $durationSecs = null): IntrospectResponse
    {
        return $this->transport->introspect($subject, $durationSecs);
    }

    /**
     * Open a persistent session holding one connection and a default context directory.
     */
    public function session(): Session
    {
        return new Session($this->transport->session());
    }

    /**
     * Close and release the underlying client handle. Idempotent.
     */
    public function close(): void
    {
        $this->transport->close();
    }
}
