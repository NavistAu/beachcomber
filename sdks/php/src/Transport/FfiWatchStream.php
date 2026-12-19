<?php

declare(strict_types=1);

namespace Beachcomber\Transport;

use Beachcomber\Envelope;
use Beachcomber\Exception\ParseError;
use Beachcomber\Exception\TimeoutError;
use Beachcomber\Parse;
use Beachcomber\Types\WatchEvent;
use FFI\CData;

final class FfiWatchStream implements WatchHandleInterface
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

    public function nextEvent(?int $timeoutMs): ?WatchEvent
    {
        if ($this->closed || $this->handle === null) {
            return null;
        }

        $ver = $this->transport->libraryVersion();
        $timeout = $timeoutMs ?? -1;
        $json = $this->transport->callOwnedString(
            fn (): ?CData => $this->transport->ffi()->bc_watch_next($this->handle, $timeout),
        );
        $env = Envelope::decode($json, $ver);
        Envelope::unwrap($env, $ver);

        $outcome = $env['outcome'] ?? null;

        return match ($outcome) {
            'event' => Parse::watchEvent($env['data'] ?? null),
            'timeout' => throw new TimeoutError('watch next_event timed out', $ver),
            'eof', 'cancelled' => null,
            default => throw new ParseError('unexpected watch outcome: ' . (string) $outcome, $ver),
        };
    }

    public function cancel(): void
    {
        if ($this->closed || $this->handle === null) {
            return;
        }

        $this->transport->ffi()->bc_watch_cancel($this->handle);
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
            $this->transport->ffi()->bc_watch_cancel($handle);
            $this->transport->ffi()->bc_watch_free($handle);
        }
    }
}
