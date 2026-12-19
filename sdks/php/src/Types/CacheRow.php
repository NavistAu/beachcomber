<?php

declare(strict_types=1);

namespace Beachcomber\Types;

final readonly class CacheRow
{
    public function __construct(
        public string $provider,
        public ?string $path,
        public string $source,
        public string $field,
        public mixed $value,
        public ?int $ageMs = null,
        public mixed $kind = null,
        public ?int $pollIntervalSecs = null,
        public ?int $pollCount = null,
        public ?int $pollsElapsed = null,
        public ?int $nextPollInSecs = null,
        public mixed $failure = null,
    ) {
    }
}
