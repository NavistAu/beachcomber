<?php

declare(strict_types=1);

namespace Beachcomber\Exception;

use Throwable;

/** A request, a response, or a template could not be parsed. */
class ParseError extends CombError
{
    public function __construct(string $message, ?string $libraryVersion = null, ?Throwable $previous = null)
    {
        parent::__construct($message, 'parse_error', $libraryVersion, $previous);
    }
}
