<?php

declare(strict_types=1);

namespace Beachcomber\Exception;

use Throwable;

/** The subprocess transport cannot perform this operation. */
class UnsupportedError extends CombError
{
    public function __construct(string $message, ?string $libraryVersion = null, ?Throwable $previous = null)
    {
        parent::__construct($message, 'unsupported', $libraryVersion, $previous);
    }
}
