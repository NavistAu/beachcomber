<?php

declare(strict_types=1);

namespace Beachcomber\Types;

final readonly class ReaperStatus
{
    public function __construct(
        public bool $armed,
        public string $visibility,
        public int $sweeps,
        public int $reaped,
        public int $killDenied,
    ) {
    }
}
