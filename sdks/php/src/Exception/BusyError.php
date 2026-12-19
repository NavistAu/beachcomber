<?php

declare(strict_types=1);

namespace Beachcomber\Exception;

use Throwable;

/** A session or watch handle is in use by another caller. */
class BusyError extends CombError
{
    public function __construct(string $message, ?string $libraryVersion = null, ?Throwable $previous = null)
    {
        parent::__construct($message, 'busy', $libraryVersion, $previous);
    }
}
