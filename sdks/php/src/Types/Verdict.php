<?php

declare(strict_types=1);

namespace Beachcomber\Types;

final readonly class Verdict
{
    public function __construct(
        public string $level,
        public string $message,
    ) {
    }
}
