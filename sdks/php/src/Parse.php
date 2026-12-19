<?php

declare(strict_types=1);

namespace Beachcomber;

use Beachcomber\Exception\ParseError;
use Beachcomber\Types\CacheRow;
use Beachcomber\Types\DaemonHealth;
use Beachcomber\Types\HelloInfo;
use Beachcomber\Types\IntrospectResponse;
use Beachcomber\Types\ReaperStatus;
use Beachcomber\Types\Verdict;
use Beachcomber\Types\WatchEvent;

/**
 * Hydrates the typed shapes of `docs/sdk-api.md` from decoded ABI JSON.
 */
final class Parse
{
    public static function hello(mixed $data): HelloInfo
    {
        $d = is_array($data) ? $data : [];

        return new HelloInfo(
            protocolVersion: (string) ($d['protocol_version'] ?? ''),
            daemonVersion: (string) ($d['daemon_version'] ?? ''),
        );
    }

    /**
     * @return list<CacheRow>
     */
    public static function cacheRows(mixed $data, ?string $libraryVersion = null): array
    {
        if (!is_array($data) || ($data !== [] && !array_is_list($data))) {
            throw new ParseError('status data is not an array', $libraryVersion);
        }

        $rows = [];
        foreach ($data as $row) {
            $r = is_array($row) ? $row : [];
            $rows[] = new CacheRow(
                provider: (string) ($r['provider'] ?? ''),
                path: isset($r['path']) ? (string) $r['path'] : null,
                source: (string) ($r['source'] ?? ''),
                field: (string) ($r['field'] ?? ''),
                value: $r['value'] ?? null,
                ageMs: isset($r['age_ms']) ? (int) $r['age_ms'] : null,
                kind: $r['kind'] ?? null,
                pollIntervalSecs: isset($r['poll_interval_secs']) ? (int) $r['poll_interval_secs'] : null,
                pollCount: isset($r['poll_count']) ? (int) $r['poll_count'] : null,
                pollsElapsed: isset($r['polls_elapsed']) ? (int) $r['polls_elapsed'] : null,
                nextPollInSecs: isset($r['next_poll_in_secs']) ? (int) $r['next_poll_in_secs'] : null,
                failure: $r['failure'] ?? null,
            );
        }

        return $rows;
    }

    /**
     * @param array<string, mixed> $r
     */
    private static function reaper(array $r): ReaperStatus
    {
        return new ReaperStatus(
            armed: (bool) ($r['armed'] ?? false),
            visibility: (string) ($r['visibility'] ?? ''),
            sweeps: (int) ($r['sweeps'] ?? 0),
            reaped: (int) ($r['reaped'] ?? 0),
            killDenied: (int) ($r['kill_denied'] ?? 0),
        );
    }

    /**
     * @param array<string, mixed> $v
     */
    private static function verdict(array $v): Verdict
    {
        return new Verdict(
            level: (string) ($v['level'] ?? ''),
            message: (string) ($v['message'] ?? ''),
        );
    }

    public static function daemonHealth(mixed $data): DaemonHealth
    {
        $d = is_array($data) ? $data : [];
        $verdicts = [];
        if (isset($d['verdicts']) && is_array($d['verdicts'])) {
            foreach ($d['verdicts'] as $v) {
                if (is_array($v)) {
                    $verdicts[] = self::verdict($v);
                }
            }
        }

        return new DaemonHealth(
            pid: (int) ($d['pid'] ?? 0),
            version: (string) ($d['version'] ?? ''),
            uptimeSecs: (int) ($d['uptime_secs'] ?? 0),
            socketPath: (string) ($d['socket_path'] ?? ''),
            configPath: isset($d['config_path']) ? (string) $d['config_path'] : null,
            requestsTotal: (int) ($d['requests_total'] ?? 0),
            inFlight: (int) ($d['in_flight'] ?? 0),
            activeWatchers: (int) ($d['active_watchers'] ?? 0),
            cacheEntries: (int) ($d['cache_entries'] ?? 0),
            watchBackend: (string) ($d['watch_backend'] ?? ''),
            reaper: isset($d['reaper']) && is_array($d['reaper']) ? self::reaper($d['reaper']) : null,
            verdicts: $verdicts,
        );
    }

    public static function introspect(string $subject, mixed $data): IntrospectResponse
    {
        if ($subject === 'daemon') {
            return new IntrospectResponse(
                subject: $subject,
                daemon: self::daemonHealth($data),
                other: null,
            );
        }

        return new IntrospectResponse(
            subject: $subject,
            daemon: null,
            other: $data ?? null,
        );
    }

    public static function watchEvent(mixed $data): WatchEvent
    {
        return new WatchEvent(data: $data ?? null);
    }
}
