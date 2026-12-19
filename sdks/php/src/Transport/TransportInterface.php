<?php

declare(strict_types=1);

namespace Beachcomber\Transport;

use Beachcomber\Types\CacheRow;
use Beachcomber\Types\HelloInfo;
use Beachcomber\Types\IntrospectResponse;

/**
 * Internal transport contract implemented by FfiTransport and SubprocessTransport.
 */
interface TransportInterface
{
    /** @return 'ffi'|'subprocess' */
    public function name(): string;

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

    /**
     * @param array<string, string>|null $env
     */
    public function eval(string $template, ?string $cwd, ?array $env): mixed;

    /**
     * @param array<string, string>|null $env
     */
    public function watch(string $key, ?string $cwd, ?array $env): WatchHandleInterface;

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

    /** @return list<CacheRow> */
    public function status(): array;

    public function hello(): HelloInfo;

    public function introspect(string $subject, ?int $durationSecs): IntrospectResponse;

    public function session(): SessionHandleInterface;

    public function close(): void;
}
