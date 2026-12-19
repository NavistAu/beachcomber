<?php

declare(strict_types=1);

namespace Beachcomber\Exception;

use Throwable;

/** No `libbeachcomber` shared library was found where discovery looks. */
class LibraryNotFoundError extends CombError
{
    public function __construct(string $message, ?string $libraryVersion = null, ?Throwable $previous = null)
    {
        parent::__construct($message, 'library_not_found', $libraryVersion, $previous);
    }
}
