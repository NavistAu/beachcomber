<?php

declare(strict_types=1);

namespace Beachcomber;

use Beachcomber\Transport\WatchHandleInterface;
use Beachcomber\Types\WatchEvent;
use Iterator;

/**
 * Watch stream returned by `Client::watch()`.
 *
 * Supports both manual polling (`nextEvent(?int $timeoutMs = null)`) and
 * `foreach ($stream as $event)` iteration.
 *
 * @implements Iterator<int, WatchEvent>
 */
final class WatchStream implements Iterator
{
    private ?WatchEvent $currentEvent = null;
    private int $index = 0;
    private bool $started = false;

    public function __construct(
        private readonly WatchHandleInterface $handle,
    ) {
    }

    public function __destruct()
    {
        $this->close();
    }

    public function nextEvent(?int $timeoutMs = null): ?WatchEvent
    {
        return $this->handle->nextEvent($timeoutMs);
    }

    public function cancel(): void
    {
        $this->handle->cancel();
    }

    public function close(): void
    {
        $this->handle->close();
    }

    public function current(): WatchEvent
    {
        /** @var WatchEvent */
        return $this->currentEvent;
    }

    public function key(): int
    {
        return $this->index;
    }

    public function next(): void
    {
        $this->index++;
        $this->currentEvent = $this->handle->nextEvent(null);
    }

    public function rewind(): void
    {
        if (!$this->started) {
            $this->started = true;
            $this->index = 0;
            $this->currentEvent = $this->handle->nextEvent(null);
        }
    }

    public function valid(): bool
    {
        return $this->currentEvent !== null;
    }
}
