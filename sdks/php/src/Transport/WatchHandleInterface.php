<?php

declare(strict_types=1);

namespace Beachcomber\Transport;

use Beachcomber\Types\WatchEvent;

interface WatchHandleInterface
{
    public function nextEvent(?int $timeoutMs): ?WatchEvent;

    public function cancel(): void;

    public function close(): void;
}
