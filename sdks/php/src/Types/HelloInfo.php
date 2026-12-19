<?php

declare(strict_types=1);

namespace Beachcomber\Types;

final readonly class HelloInfo
{
    public function __construct(
        public string $protocolVersion,
        public string $daemonVersion,
    ) {
    }
}
