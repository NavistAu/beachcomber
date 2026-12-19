<?php

declare(strict_types=1);

namespace Beachcomber\Types;

final readonly class DaemonHealth
{
    /**
     * @param list<Verdict> $verdicts
     */
    public function __construct(
        public int $pid,
        public string $version,
        public int $uptimeSecs,
        public string $socketPath,
        public ?string $configPath,
        public int $requestsTotal,
        public int $inFlight,
        public int $activeWatchers,
        public int $cacheEntries,
        public string $watchBackend,
        public ?ReaperStatus $reaper,
        public array $verdicts,
    ) {
    }
}
