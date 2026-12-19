<?php

declare(strict_types=1);

namespace Beachcomber\Exception;

use Throwable;

/** The daemon speaks a protocol whose major version is incompatible with the library. */
class ProtocolMismatchError extends CombError
{
    public function __construct(string $message, ?string $libraryVersion = null, ?Throwable $previous = null)
    {
        parent::__construct($message, 'protocol_mismatch', $libraryVersion, $previous);
    }
}
