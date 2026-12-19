<?php

declare(strict_types=1);

namespace Beachcomber;

use Beachcomber\Transport\SessionHandleInterface;

/**
 * Persistent connection and default directory context opened from `Client::session()`.
 */
final class Session
{
    public function __construct(
        private readonly SessionHandleInterface $handle,
    ) {
    }

    public function __destruct()
    {
        $this->close();
    }

    public function setContext(string $path): void
    {
        $this->handle->setContext($path);
    }

    /**
     * @param array<string, string>|null $env
     */
    public function get(
        string $key,
        ?string $cwd = null,
        ?array $env = null,
        ?bool $force = null,
        ?string $wait = null,
    ): mixed {
        return $this->handle->get($key, $cwd, $env, $force, $wait);
    }

    public function put(
        string $key,
        mixed $data,
        ?string $ttl = null,
        ?string $path = null,
        ?bool $persist = null,
    ): void {
        $this->handle->put($key, $data, $ttl, $path, $persist);
    }

    /**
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
        return $this->handle->io($putKey, $getKey, $input, $cwd, $env, $force, $wait, $ttl, $persist);
    }

    public function refresh(string $key, ?string $path = null): void
    {
        $this->handle->refresh($key, $path);
    }

    public function close(): void
    {
        $this->handle->close();
    }
}
