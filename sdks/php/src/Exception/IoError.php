<?php

declare(strict_types=1);

namespace Beachcomber\Exception;

use Throwable;

/** A read or write on the socket failed, or a closed handle was used. */
class IoError extends CombError
{
    public function __construct(string $message, ?string $libraryVersion = null, ?Throwable $previous = null)
    {
        parent::__construct($message, 'io_error', $libraryVersion, $previous);
    }
}
