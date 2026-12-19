<?php

declare(strict_types=1);

namespace Beachcomber\Types;

final readonly class WatchEvent
{
    public function __construct(
        public mixed $data,
    ) {
    }
}
