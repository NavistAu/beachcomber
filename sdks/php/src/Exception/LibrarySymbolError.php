<?php

declare(strict_types=1);

namespace Beachcomber\Exception;

use Throwable;

/** The loaded `libbeachcomber` library lacks a `bc_*` symbol this SDK calls. */
class LibrarySymbolError extends CombError
{
    public function __construct(string $message, ?string $libraryVersion = null, ?Throwable $previous = null)
    {
        parent::__construct($message, 'library_symbol', $libraryVersion, $previous);
    }
}
