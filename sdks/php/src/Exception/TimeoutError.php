<?php

declare(strict_types=1);

namespace Beachcomber\Exception;

use Throwable;

/** A read or write ran out `timeoutMs`, or `nextEvent` ran out its timeout. */
class TimeoutError extends CombError
{
    public function __construct(string $message, ?string $libraryVersion = null, ?Throwable $previous = null)
    {
        parent::__construct($message, 'timeout', $libraryVersion, $previous);
    }
}
