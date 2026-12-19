<?php

declare(strict_types=1);

namespace Beachcomber\Exception;

use Throwable;

/** The daemon refused the request, or a template failed to render. */
class ServerError extends CombError
{
    public function __construct(string $message, ?string $libraryVersion = null, ?Throwable $previous = null)
    {
        parent::__construct($message, 'server_error', $libraryVersion, $previous);
    }
}
