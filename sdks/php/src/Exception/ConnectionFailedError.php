<?php

declare(strict_types=1);

namespace Beachcomber\Exception;

use Throwable;

/** An explicit `socketPath` could not be connected to. */
class ConnectionFailedError extends CombError
{
    public function __construct(string $message, ?string $libraryVersion = null, ?Throwable $previous = null)
    {
        parent::__construct($message, 'connection_failed', $libraryVersion, $previous);
    }
}
