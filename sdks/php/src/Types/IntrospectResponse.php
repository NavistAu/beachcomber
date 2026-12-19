<?php

declare(strict_types=1);

namespace Beachcomber\Types;

final readonly class IntrospectResponse
{
    public function __construct(
        public string $subject,
        public ?DaemonHealth $daemon,
        public mixed $other,
    ) {
    }
}
