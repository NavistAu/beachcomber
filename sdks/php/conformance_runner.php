#!/usr/bin/env php
<?php

declare(strict_types=1);

/**
 * Protocol conformance runner for the beachcomber PHP SDK.
 *
 * Loads tests/conformance/**\/*.json fixtures from the repository root, spawns
 * a fresh `comb daemon` per fixture, drives the PHP SDK against it, and
 * reports pass/fail.
 *
 * Usage:
 *   COMB_BIN=/path/to/comb php sdks/php/conformance_runner.php
 *   BEACHCOMBER_PHP_TRANSPORT=subprocess COMB_BIN=/path/to/comb php sdks/php/conformance_runner.php
 */

require __DIR__ . '/vendor/autoload.php';

use Beachcomber\Client;
use Beachcomber\Exception\CombError;
use Beachcomber\Exception\UnsupportedError;
use Beachcomber\Types\DaemonHealth;
use Beachcomber\Types\HelloInfo;
use Beachcomber\Types\IntrospectResponse;
use Beachcomber\Types\WatchEvent;

$repoRoot = dirname(__DIR__, 2);
$combBin = getenv('COMB_BIN');
if ($combBin === false || $combBin === '') {
    $combBin = $repoRoot . '/target/debug/comb';
}

if (!is_executable($combBin)) {
    fwrite(STDERR, "comb binary not found or not executable: {$combBin}\n");
    fwrite(STDERR, "Set COMB_BIN=/path/to/comb or build with: cargo build\n");
    exit(1);
}

$conformanceDir = $repoRoot . '/tests/conformance';
$fixturePaths = [];
$it = new RecursiveIteratorIterator(new RecursiveDirectoryIterator($conformanceDir));
foreach ($it as $file) {
    /** @var SplFileInfo $file */
    if ($file->isFile() && $file->getExtension() === 'json') {
        $fixturePaths[] = $file->getPathname();
    }
}
sort($fixturePaths);

$fixtures = array_map(
    static fn (string $p): array => json_decode((string) file_get_contents($p), true, 512, JSON_THROW_ON_ERROR),
    $fixturePaths,
);

$supportedOps = ['hello', 'get', 'refresh', 'put', 'status', 'context', 'watch', 'introspect', 'eval'];
$rawValueOps = ['get', 'eval'];
$knownExpectKeys = [
    'status', 'data_type', 'data_equals', 'data_as_text',
    'data_contains_field', 'data_field_equals', 'error_contains',
];

$passed = 0;
$failed = 0;
$skipped = 0;
$errors = [];

$rmrf = static function (string $dir) use (&$rmrf): void {
    if (!is_dir($dir)) {
        return;
    }
    $items = scandir($dir);
    if ($items === false) {
        return;
    }
    foreach ($items as $item) {
        if ($item === '.' || $item === '..') {
            continue;
        }
        $p = $dir . '/' . $item;
        if (is_link($p) || is_file($p)) {
            @unlink($p);
        } elseif (is_dir($p)) {
            $rmrf($p);
        }
    }
    @rmdir($dir);
};

$extractData = static function (mixed $result, string $op) use ($rawValueOps): mixed {
    if (in_array($op, $rawValueOps, true)) {
        return $result;
    }
    if ($result instanceof HelloInfo) {
        return [
            'protocol_version' => $result->protocolVersion,
            'daemon_version' => $result->daemonVersion,
        ];
    }
    if ($result instanceof IntrospectResponse) {
        if ($result->daemon instanceof DaemonHealth) {
            $h = $result->daemon;
            return [
                'pid' => $h->pid,
                'version' => $h->version,
                'uptime_secs' => $h->uptimeSecs,
                'socket_path' => $h->socketPath,
                'config_path' => $h->configPath,
                'requests_total' => $h->requestsTotal,
                'in_flight' => $h->inFlight,
                'active_watchers' => $h->activeWatchers,
                'cache_entries' => $h->cacheEntries,
            ];
        }
        return $result->other;
    }
    if ($result instanceof WatchEvent) {
        return $result->data;
    }
    return $result;
};

$asText = static function (mixed $data): ?string {
    if (is_string($data)) {
        return $data;
    }
    if (is_bool($data)) {
        return $data ? 'true' : 'false';
    }
    if (is_int($data) || is_float($data)) {
        return (string) $data;
    }
    if ($data === null) {
        return null;
    }
    return json_encode($data, JSON_THROW_ON_ERROR);
};

echo 'Loaded ' . count($fixtures) . " conformance fixtures\n";
echo "comb binary: {$combBin}\n\n";

foreach ($fixtures as $fixture) {
    $name = (string) $fixture['name'];
    $allOps = array_map(static fn (array $s): string => (string) $s['op'], $fixture['setup'] ?? []);
    $allOps[] = (string) $fixture['test']['op'];
    $unsupported = null;
    foreach ($allOps as $o) {
        if (!in_array($o, $supportedOps, true)) {
            $unsupported = $o;
            break;
        }
    }
    if ($unsupported !== null) {
        $skipped++;
        echo "SKIP  {$name}: unsupported op '{$unsupported}'\n";
        continue;
    }

    $expect = $fixture['expect'] ?? [];
    $unknown = array_diff(array_keys($expect), $knownExpectKeys);
    if ($unknown !== []) {
        $failed++;
        $errors[] = "{$name}: unknown expectation key(s): " . implode(', ', $unknown);
        echo "FAIL  {$name}\n";
        continue;
    }

    $baseTmp = is_dir('/tmp') && is_writable('/tmp') ? '/tmp' : sys_get_temp_dir();
    $tmpDir = $baseTmp . '/bc-php-conf-' . bin2hex(random_bytes(6));
    mkdir($tmpDir, 0755, true);
    $socketPath = $tmpDir . '/sock';

    $env = [
        'PATH' => (string) getenv('PATH'),
        'BEACHCOMBER_SOCKET' => $socketPath,
        'HOME' => $tmpDir,
        'XDG_CONFIG_HOME' => $tmpDir,
        'XDG_STATE_HOME' => $tmpDir . '/.local/state',
    ];
    $descriptors = [
        0 => ['file', '/dev/null', 'r'],
        1 => ['file', '/dev/null', 'w'],
        2 => ['file', '/dev/null', 'w'],
        3 => ['pipe', 'w'],
    ];
    $proc = proc_open([$combBin, 'daemon', '--socket', $socketPath, '--ready-fd', '3'], $descriptors, $pipes, null, $env);
    if (!is_resource($proc)) {
        $failed++;
        $errors[] = "{$name}: failed to spawn comb daemon";
        echo "FAIL  {$name}\n";
        $rmrf($tmpDir);
        continue;
    }

    $readyPipe = $pipes[3];
    stream_set_blocking($readyPipe, false);
    $read = [$readyPipe];
    $write = null;
    $except = null;
    $ready = false;
    if (@stream_select($read, $write, $except, 5, 0) > 0) {
        $ready = (fgets($readyPipe) === "\n");
    }
    fclose($readyPipe);

    $client = null;
    try {
        if (!$ready) {
            throw new RuntimeException("daemon did not serve {$socketPath}");
        }
        $client = new Client(socketPath: $socketPath, timeoutMs: 5000);
        $defaultCwd = dirname($socketPath);

        $executeOp = static function (array $step, array $fix = []) use ($client, $defaultCwd): mixed {
            $op = (string) $step['op'];
            $args = $step['args'] ?? [];
            $cwd = $fix['cwd'] ?? $defaultCwd;
            $opEnv = $fix['env'] ?? null;

            return match ($op) {
                'get' => $client->get(
                    (string) $args['key'],
                    cwd: $cwd,
                    env: $opEnv,
                    force: (bool) ($args['force'] ?? false),
                    wait: isset($args['wait']) ? (string) $args['wait'] : null,
                ),
                'refresh' => $client->refresh((string) $args['key'], path: $args['path'] ?? null),
                'put' => $client->put(
                    (string) $args['key'],
                    $args['data'] ?? null,
                    ttl: isset($args['ttl']) ? (string) $args['ttl'] : null,
                    path: isset($args['path']) ? (string) $args['path'] : null,
                    persist: ($args['persist'] ?? false) === true,
                ),
                'hello' => $client->hello(),
                'status' => $client->status(),
                'introspect' => $client->introspect(
                    (string) $args['subject'],
                    durationSecs: isset($args['duration_secs']) ? (int) $args['duration_secs'] : null,
                ),
                'context' => null,
                'watch' => (static function () use ($client, $args, $cwd, $opEnv): ?WatchEvent {
                    $stream = $client->watch((string) $args['key'], cwd: $cwd, env: $opEnv);
                    try {
                        return $stream->nextEvent(5000);
                    } finally {
                        $stream->close();
                    }
                })(),
                'eval' => $client->eval((string) $args['template'], cwd: $cwd, env: $opEnv),
                default => throw new RuntimeException("unknown op: {$op}"),
            };
        };

        foreach ($fixture['setup'] ?? [] as $step) {
            $executeOp($step);
        }

        $op = (string) $fixture['test']['op'];
        $result = $executeOp($fixture['test'], $fixture);

        // Check status
        $expectedStatus = $expect['status'] ?? null;
        $statusErr = null;
        if ($expectedStatus === 'hit') {
            $hit = in_array($op, $rawValueOps, true)
                ? ($result !== null)
                : ($result instanceof WatchEvent && $result->data !== null);
            if (!$hit) {
                $statusErr = 'expected status hit but data was absent';
            }
        } elseif ($expectedStatus === 'miss') {
            $miss = in_array($op, $rawValueOps, true)
                ? ($result === null)
                : ($result instanceof WatchEvent && $result->data === null);
            if (!$miss) {
                $statusErr = 'expected status miss but got ' . json_encode($result);
            }
        } elseif ($expectedStatus === 'error') {
            $statusErr = 'expected status error but op succeeded';
        } elseif ($expectedStatus !== null && $expectedStatus !== 'ok') {
            $statusErr = "unknown expect status: {$expectedStatus}";
        }

        if ($statusErr !== null) {
            $failed++;
            $errors[] = "{$name}: {$statusErr}";
            echo "FAIL  {$name}\n";
        } else {
            $before = count($errors);
            $data = $extractData($result, $op);

            if (isset($expect['data_type'])) {
                $actual = match (true) {
                    $data === null => 'null',
                    is_bool($data) => 'bool',
                    is_int($data) || is_float($data) => 'number',
                    is_string($data) => 'string',
                    is_array($data) && ($data === [] ? $expect['data_type'] === 'array' : array_is_list($data)) => 'array',
                    is_array($data) => 'object',
                    default => get_debug_type($data),
                };
                if ($actual !== $expect['data_type']) {
                    $errors[] = "{$name}: data_type expected '{$expect['data_type']}', got '{$actual}'";
                }
            }

            if (array_key_exists('data_equals', $expect) && $data != $expect['data_equals']) {
                $errors[] = "{$name}: data_equals expected " . json_encode($expect['data_equals']) . ', got ' . json_encode($data);
            }

            if (isset($expect['data_contains_field'])) {
                $field = (string) $expect['data_contains_field'];
                if (!is_array($data) || !array_key_exists($field, $data)) {
                    $errors[] = "{$name}: data_contains_field '{$field}' not present";
                }
            }

            if (isset($expect['data_field_equals'])) {
                $field = (string) $expect['data_field_equals']['field'];
                $val = $expect['data_field_equals']['value'];
                if (!is_array($data) || !array_key_exists($field, $data) || $data[$field] != $val) {
                    $errors[] = "{$name}: data_field_equals failed for '{$field}'";
                }
            }

            if (array_key_exists('data_as_text', $expect)) {
                $actualText = $asText($data) ?? '';
                if ($actualText !== (string) $expect['data_as_text']) {
                    $errors[] = "{$name}: data_as_text expected '{$expect['data_as_text']}', got '{$actualText}'";
                }
            }

            if (count($errors) > $before) {
                $failed++;
                echo "FAIL  {$name}\n";
            } else {
                $passed++;
                echo "pass  {$name}\n";
            }
        }
    } catch (UnsupportedError $e) {
        $skipped++;
        echo "SKIP  {$name}: {$e->getMessage()}\n";
    } catch (CombError $e) {
        if (($expect['status'] ?? null) === 'error') {
            $needle = $expect['error_contains'] ?? null;
            if ($needle !== null && !str_contains($e->getMessage(), (string) $needle)) {
                $failed++;
                $errors[] = "{$name}: error message '{$e->getMessage()}' does not contain '{$needle}'";
                echo "FAIL  {$name}\n";
            } else {
                $passed++;
                echo "pass  {$name}\n";
            }
        } else {
            $failed++;
            $errors[] = "{$name}: unexpected CombError ({$e->kind}): {$e->getMessage()}";
            echo "FAIL  {$name}\n";
        }
    } catch (Throwable $e) {
        $failed++;
        $errors[] = "{$name}: unexpected exception: " . $e::class . ': ' . $e->getMessage();
        echo "FAIL  {$name}\n";
    } finally {
        $client?->close();
        proc_terminate($proc);
        proc_close($proc);
        $rmrf($tmpDir);
    }
}

echo "\nResults: {$passed} passed, {$failed} failed, {$skipped} skipped out of " . ($passed + $failed + $skipped) . " fixtures\n";
if ($errors !== []) {
    echo "\nFailures:\n";
    foreach ($errors as $err) {
        echo "  - {$err}\n";
    }
}

exit($failed === 0 ? 0 : 1);
