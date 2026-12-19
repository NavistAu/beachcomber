<?php

declare(strict_types=1);

namespace Beachcomber\Exception;

use Throwable;

/** The native library panicked; the panic was caught at the FFI boundary. */
class PanicError extends CombError
{
    public function __construct(string $message, ?string $libraryVersion = null, ?Throwable $previous = null)
    {
        parent::__construct($message, 'panic', $libraryVersion, $previous);
    }
}
