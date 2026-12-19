<?php

declare(strict_types=1);

namespace Beachcomber\Transport;

interface SessionHandleInterface
{
    public function setContext(string $path): void;

    /**
     * @param array<string, string>|null $env
     */
    public function get(
        string $key,
        ?string $cwd,
        ?array $env,
        ?bool $force,
        ?string $wait,
    ): mixed;

    public function put(
        string $key,
        mixed $data,
        ?string $ttl,
        ?string $path,
        ?bool $persist,
    ): void;

    /**
     * @param array<string, string>|null $env
     */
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
    ): mixed;

    public function refresh(string $key, ?string $path): void;

    public function close(): void;
}
