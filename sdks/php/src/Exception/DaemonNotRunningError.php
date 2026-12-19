<?php

declare(strict_types=1);

namespace Beachcomber\Exception;

use Throwable;

/** No daemon answers, and none was started. */
class DaemonNotRunningError extends CombError
{
    public function __construct(string $message, ?string $libraryVersion = null, ?Throwable $previous = null)
    {
        parent::__construct($message, 'daemon_not_running', $libraryVersion, $previous);
    }
}
