<?php

declare(strict_types=1);

namespace Beachcomber\Transport;

use Beachcomber\Exception\IoError;
use FFI\CData;

final class FfiSession implements SessionHandleInterface
{
    private ?CData $handle;
    private bool $closed = false;

    public function __construct(
        private readonly FfiTransport $transport,
        CData $handle,
    ) {
        $this->handle = $handle;
    }

    public function __destruct()
    {
        $this->close();
    }

    public function setContext(string $path): void
    {
        $handle = $this->requireHandle();
        $this->transport->callEnvelope(fn (): ?CData => $this->transport->ffi()->bc_session_set_context($handle, $path));
    }

    public function get(
        string $key,
        ?string $cwd,
        ?array $env,
        ?bool $force,
        ?string $wait,
    ): mixed {
        $handle = $this->requireHandle();
        $ver = $this->transport->libraryVersion();
        $envJson = FfiTransport::encodeEnv($env, $ver);
        $optsJson = FfiTransport::encodeGetOptions($force, $wait, $ver);

        return $this->transport->callEnvelope(
            fn (): ?CData => $this->transport->ffi()->bc_session_get($handle, $key, $cwd, $envJson, $optsJson),
        );
    }

    public function put(
        string $key,
        mixed $data,
        ?string $ttl,
        ?string $path,
        ?bool $persist,
    ): void {
        $handle = $this->requireHandle();
        $jsonData = FfiTransport::encodeJsonValue($data, $this->transport->libraryVersion());

        $this->transport->callEnvelope(
            fn (): ?CData => $this->transport->ffi()->bc_session_put(
                $handle,
                $key,
                $jsonData,
                $ttl,
                $path,
                (bool) ($persist ?? false),
            ),
        );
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
        $handle = $this->requireHandle();
        $ver = $this->transport->libraryVersion();
        $jsonInput = is_string($input) ? $input : FfiTransport::encodeJsonValue($input, $ver);
        $envJson = FfiTransport::encodeEnv($env, $ver);
        $optsJson = FfiTransport::encodeIoOptions($force, $wait, $ttl, $persist, $ver);

        return $this->transport->callEnvelope(
            fn (): ?CData => $this->transport->ffi()->bc_session_io(
                $handle,
                $putKey,
                $getKey,
                $jsonInput,
                $cwd,
                $envJson,
                $optsJson,
            ),
        );
    }

    public function refresh(string $key, ?string $path): void
    {
        $handle = $this->requireHandle();
        $this->transport->callEnvelope(
            fn (): ?CData => $this->transport->ffi()->bc_session_refresh($handle, $key, $path),
        );
    }

    public function close(): void
    {
        if ($this->closed) {
            return;
        }
        $this->closed = true;
        if ($this->handle !== null) {
            $handle = $this->handle;
            $this->handle = null;
            $this->transport->ffi()->bc_session_close($handle);
        }
    }

    private function requireHandle(): CData
    {
        if ($this->closed || $this->handle === null) {
            throw new IoError('the session is closed', $this->transport->libraryVersion());
        }

        return $this->handle;
    }
}
