<?php

declare(strict_types=1);

namespace Beachcomber\Transport;

use Beachcomber\Exception\IoError;

final class SubprocessSession implements SessionHandleInterface
{
    private ?string $contextPath = null;
    private bool $closed = false;

    public function __construct(
        private readonly SubprocessTransport $transport,
    ) {
    }

    public function setContext(string $path): void
    {
        $this->requireOpen();
        $this->contextPath = $path;
    }

    public function get(
        string $key,
        ?string $cwd,
        ?array $env,
        ?bool $force,
        ?string $wait,
    ): mixed {
        $this->requireOpen();

        return $this->transport->get($key, $cwd ?? $this->contextPath, $env, $force, $wait);
    }

    public function put(
        string $key,
        mixed $data,
        ?string $ttl,
        ?string $path,
        ?bool $persist,
    ): void {
        $this->requireOpen();
        $this->transport->put($key, $data, $ttl, $path ?? $this->contextPath, $persist);
    }

    public function io(
        string $putKey,
        string $getKey,
        mixed $input,
        ?string $cwd,
        ?array $env,
        ?bool $force,
        ?string $wait,
        ?string $ttl,
        ?bool $persist,
    ): mixed {
        $this->requireOpen();

        return $this->transport->io(
            $putKey,
            $getKey,
            $input,
            $cwd ?? $this->contextPath,
            $env,
            $force,
            $wait,
            $ttl,
            $persist,
        );
    }

    public function refresh(string $key, ?string $path): void
    {
        $this->requireOpen();
        $this->transport->refresh($key, $path ?? $this->contextPath);
    }

    public function close(): void
    {
        $this->closed = true;
    }

    private function requireOpen(): void
    {
        if ($this->closed) {
            throw new IoError('the session is closed', $this->transport->identity());
        }
    }
}
