<?php

declare(strict_types=1);

namespace Beachcomber\Transport;

use Beachcomber\Discovery;
use Beachcomber\Envelope;
use Beachcomber\Exception\IoError;
use Beachcomber\Exception\LibraryNotFoundError;
use Beachcomber\Exception\ParseError;
use Beachcomber\Exception\TimeoutError;
use Beachcomber\Exception\UnsupportedError;
use Beachcomber\Parse;
use Beachcomber\Types\CacheRow;
use Beachcomber\Types\HelloInfo;
use Beachcomber\Types\IntrospectResponse;
use JsonException;

/**
 * Fallback transport that shells out to the `comb` binary via `proc_open`.
 *
 * Entered only when `ext-ffi` is unavailable or blocked by `ffi.enable` in the
 * current SAPI (e.g. stock PHP-FPM without OPcache preload). Mirrors
 * `sdks/node/src/subprocess_transport.ts`.
 */
final class SubprocessTransport implements TransportInterface
{
    private const PROTOCOL_REFUSAL = 'the daemon speaks protocol ';

    private string $combBin;
    private string $identity;
    private ?string $socketPath;
    private ?int $timeoutMs;
    private ?bool $autostart;
    private bool $exec;
    private bool $closed = false;

    /**
     * @param array<string, mixed> $options
     */
    public function __construct(array $options = [])
    {
        if (array_key_exists('connect_timeout_ms', $options) && $options['connect_timeout_ms'] !== null) {
            throw new UnsupportedError(
                'connectTimeoutMs is not supported over the subprocess transport (ext-ffi unavailable). '
                . 'Enable ext-ffi for the full-fidelity FFI transport.',
            );
        }

        if (array_key_exists('timeout_ms', $options) && $options['timeout_ms'] !== null) {
            $t = (int) $options['timeout_ms'];
            if ($t < 1) {
                throw new ParseError('timeout_ms must be at least 1');
            }
            $this->timeoutMs = $t;
        } else {
            $this->timeoutMs = null;
        }

        $this->socketPath = isset($options['socket_path']) ? (string) $options['socket_path'] : null;
        $this->autostart = array_key_exists('autostart', $options) ? (bool) $options['autostart'] : null;
        $this->exec = (bool) ($options['exec'] ?? false);

        $this->combBin = self::resolveCombBin();
        $this->identity = 'subprocess:' . $this->combBin;
    }

    public function __destruct()
    {
        $this->close();
    }

    public function name(): string
    {
        return 'subprocess';
    }

    public function identity(): string
    {
        return $this->identity;
    }

    public function combBin(): string
    {
        return $this->combBin;
    }

    public function get(
        string $key,
        ?string $cwd,
        ?array $env,
        ?bool $force,
        ?string $wait,
    ): mixed {
        $this->requireOpen();
        $args = [
            ...$this->colourArgs($env),
            ...$this->execArgs(),
            'get',
            '-f',
            'json',
            ...self::pathArgs($cwd),
        ];
        if ($force === true) {
            $args[] = '--force';
        }
        if ($wait !== null) {
            $args[] = '--wait=' . $wait;
        }
        $args[] = '--';
        $args[] = $key;

        $timeoutMs = $this->effectiveTimeoutMs($wait);
        $res = $this->runComb($args, $env, null, $timeoutMs);

        return Envelope::unwrap($this->getEnvelope($key, $res['code'], $res['stdout'], $res['stderr']), $this->identity);
    }

    public function eval(string $template, ?string $cwd, ?array $env): mixed
    {
        $this->requireOpen();
        $args = [
            ...$this->colourArgs($env),
            ...$this->execArgs(),
            'eval',
            '-f',
            'json',
            ...self::pathArgs($cwd),
            '--',
            $template,
        ];
        $res = $this->runComb($args, $env, null, $this->timeoutMs);

        if ($res['code'] !== 0) {
            $mismatch = self::protocolRefusal($res['stderr']);
            if ($mismatch !== null) {
                Envelope::unwrap($mismatch, $this->identity);
            }
            $text = trim($res['stderr']);
            if ($text === '' || str_starts_with($text, 'error: daemon:')) {
                Envelope::unwrap(self::envelopeFromFailure($res['stderr']), $this->identity);
            }
            $firstLine = explode("\n", $text, 2)[0];
            $msg = preg_replace('/^error: (<eval>: )?/', '', $firstLine) ?? $firstLine;
            Envelope::unwrap(['ok' => false, 'error' => ['kind' => 'server_error', 'message' => $msg]], $this->identity);
        }

        $trimmed = trim($res['stdout']);

        return $trimmed === '' ? null : self::decodeJson($trimmed, $this->identity);
    }

    public function watch(string $key, ?string $cwd, ?array $env): WatchHandleInterface
    {
        $this->requireOpen();
        $cmd = [
            $this->combBin,
            ...$this->socketArgs(),
            ...$this->colourArgs($env),
            ...$this->execArgs(),
            'watch',
            '-f',
            'json',
            ...self::pathArgs($cwd),
            '--',
            $key,
        ];

        return new SubprocessWatchStream($cmd, $env, $key, $this->identity);
    }

    public function put(
        string $key,
        mixed $data,
        ?string $ttl,
        ?string $path,
        ?bool $persist,
    ): void {
        $this->requireOpen();
        $jsonData = FfiTransport::encodeJsonValue($data, $this->identity);
        $args = [
            ($persist === true) ? 'persist' : 'put',
            ...self::pathArgs($path),
        ];
        if ($ttl !== null) {
            $args[] = '--ttl';
            $args[] = $ttl;
        }
        $args[] = '--';
        $args[] = $key;
        $args[] = $jsonData;

        $res = $this->runComb($args, null, null, $this->timeoutMs);
        if ($res['code'] !== 0) {
            Envelope::unwrap(self::envelopeFromFailure($res['stderr']), $this->identity);
        }
    }

    public function io(
        string $putKey,
        string $getKey,
        mixed $input,
        ?string $cwd,
        ?array $env,
        ?bool $force,
        ?string $wait,
        ?string $ttl,
        ?bool $persist,
    ): mixed {
        $this->requireOpen();
        $jsonInput = is_string($input) ? $input : FfiTransport::encodeJsonValue($input, $this->identity);
        $args = [
            ...$this->colourArgs($env),
            ...$this->execArgs(),
            'io',
            '-f',
            'json',
            ...self::pathArgs($cwd),
        ];
        if ($force === true) {
            $args[] = '--force';
        }
        if ($wait !== null) {
            $args[] = '--wait=' . $wait;
        }
        if ($ttl !== null) {
            $args[] = '--ttl=' . $ttl;
        }
        if ($persist === true) {
            $args[] = '--persist';
        }
        $args[] = '--';
        $args[] = $putKey;
        $args[] = $getKey;

        $timeoutMs = $this->effectiveTimeoutMs($wait);
        $res = $this->runComb($args, $env, $jsonInput, $timeoutMs);

        if (
            $res['code'] !== 0
            && preg_match('/^error: .*(input has no field|input field .* is not a string or number|needs input, and there is none)/m', $res['stderr'], $m) === 1
        ) {
            $msg = substr($m[0], strlen('error: '));
            Envelope::unwrap(['ok' => false, 'error' => ['kind' => 'parse_error', 'message' => $msg]], $this->identity);
        }

        return Envelope::unwrap($this->getEnvelope($getKey, $res['code'], $res['stdout'], $res['stderr']), $this->identity);
    }

    public function refresh(string $key, ?string $path): void
    {
        $this->requireOpen();
        $args = ['refresh', ...self::pathArgs($path), '--', $key];
        $res = $this->runComb($args, null, null, $this->timeoutMs);

        if ($res['code'] !== 0) {
            $mismatch = self::protocolRefusal($res['stderr']);
            if ($mismatch !== null) {
                Envelope::unwrap($mismatch, $this->identity);
            }
            $trimmed = trim($res['stderr']);
            $refusal = "error: {$key}: ";
            if (!str_starts_with($trimmed, $refusal)) {
                Envelope::unwrap(self::envelopeFromFailure($res['stderr']), $this->identity);
            }
            Envelope::unwrap(
                ['ok' => false, 'error' => ['kind' => 'server_error', 'message' => substr($trimmed, strlen($refusal))]],
                $this->identity,
            );
        }
    }

    /** @return list<CacheRow> */
    public function status(): array
    {
        $this->requireOpen();
        $args = [...$this->execArgs(), 'status', '-f', 'json'];
        $res = $this->runComb($args, null, null, $this->timeoutMs);
        if ($res['code'] !== 0) {
            Envelope::unwrap(self::envelopeFromFailure($res['stderr']), $this->identity);
        }

        $rows = [];
        foreach (explode("\n", $res['stdout']) as $line) {
            $line = trim($line);
            if ($line === '') {
                continue;
            }
            $rows[] = self::decodeJson($line, $this->identity);
        }

        return Parse::cacheRows($rows, $this->identity);
    }

    public function hello(): HelloInfo
    {
        $this->requireOpen();
        throw new UnsupportedError(
            'hello is not supported over the subprocess transport (ext-ffi unavailable). '
            . 'Enable ext-ffi for the full-fidelity FFI transport.',
            $this->identity,
        );
    }

    public function introspect(string $subject, ?int $durationSecs): IntrospectResponse
    {
        $this->requireOpen();
        throw new UnsupportedError(
            'introspect is not supported over the subprocess transport (ext-ffi unavailable). '
            . 'Enable ext-ffi for the full-fidelity FFI transport.',
            $this->identity,
        );
    }

    public function session(): SessionHandleInterface
    {
        $this->requireOpen();

        return new SubprocessSession($this);
    }

    public function close(): void
    {
        $this->closed = true;
    }

    /**
     * @internal
     * @return array<string, mixed>|null
     */
    public static function protocolRefusal(string $stderr): ?array
    {
        foreach (explode("\n", $stderr) as $line) {
            $pos = strpos($line, self::PROTOCOL_REFUSAL);
            if ($pos !== false && str_contains($line, 'which cannot talk')) {
                return [
                    'ok' => false,
                    'error' => [
                        'kind' => 'protocol_mismatch',
                        'message' => substr($line, $pos),
                    ],
                ];
            }
        }

        return null;
    }

    /**
     * @internal
     * @return array<string, mixed>
     */
    public static function envelopeFromFailure(string $stderr): array
    {
        $refused = self::protocolRefusal($stderr);
        if ($refused !== null) {
            return $refused;
        }

        $text = trim($stderr);
        if ($text === '') {
            $text = 'comb exited with a non-zero status';
        }

        $kind = preg_match('/connection refused|no such file or directory|daemon is not running/i', $text) === 1
            ? 'daemon_not_running'
            : 'server_error';

        return ['ok' => false, 'error' => ['kind' => $kind, 'message' => $text]];
    }

    /**
     * @internal
     * @return array<string, mixed>
     */
    public static function getEnvelope(string $key, int $code, string $stdout, string $stderr): array
    {
        if ($code !== 0) {
            $mismatch = self::protocolRefusal($stderr);
            if ($mismatch !== null) {
                return $mismatch;
            }
            if (preg_match("/^error: invalid value '.*' for '--wait <[^>]*>': (.*)$/m", $stderr, $m) === 1) {
                return ['ok' => false, 'error' => ['kind' => 'parse_error', 'message' => $m[1]]];
            }
            $lines = explode("\n", $stderr);
            $prefix = "error: {$key}: ";
            foreach ($lines as $line) {
                if (str_starts_with($line, $prefix)) {
                    return ['ok' => false, 'error' => ['kind' => 'server_error', 'message' => substr($line, strlen($prefix))]];
                }
            }
            foreach ($lines as $line) {
                if (str_starts_with($line, "error: {$key}.") || str_starts_with($line, "error: {$key}[")) {
                    return ['ok' => false, 'error' => ['kind' => 'server_error', 'message' => trim(substr($line, strlen('error: ')))]];
                }
            }

            return self::envelopeFromFailure($stderr);
        }

        $trimmed = trim($stdout);
        if ($trimmed === '') {
            return ['ok' => true, 'data' => null];
        }

        return ['ok' => true, 'data' => self::decodeJson($trimmed)];
    }

    private function requireOpen(): void
    {
        if ($this->closed) {
            throw new IoError('the client is closed', $this->identity);
        }
    }

    /**
     * @param list<string> $args
     * @param array<string, string>|null $env
     * @return array{code: int, stdout: string, stderr: string}
     */
    private function runComb(array $args, ?array $env, ?string $stdin, ?int $timeoutMs): array
    {
        if (!is_file($this->combBin) || !is_executable($this->combBin)) {
            throw new LibraryNotFoundError(
                "failed to spawn '{$this->combBin}': executable not found",
                $this->identity,
            );
        }

        $cmd = [$this->combBin, ...$this->socketArgs(), ...$args];
        $descriptors = [
            0 => ['pipe', 'r'],
            1 => ['pipe', 'w'],
            2 => ['pipe', 'w'],
        ];

        $proc = @proc_open($cmd, $descriptors, $pipes, null, $env);
        if (!is_resource($proc)) {
            throw new IoError("failed to spawn '{$this->combBin}'", $this->identity);
        }

        if ($stdin !== null) {
            fwrite($pipes[0], $stdin);
        }
        fclose($pipes[0]);

        stream_set_blocking($pipes[1], false);
        stream_set_blocking($pipes[2], false);

        $stdout = '';
        $stderr = '';
        $deadline = $timeoutMs !== null ? (microtime(true) + ($timeoutMs / 1000.0)) : null;

        $open = [1 => $pipes[1], 2 => $pipes[2]];
        while ($open !== []) {
            $sec = null;
            $usec = 0;
            if ($deadline !== null) {
                $remaining = $deadline - microtime(true);
                if ($remaining <= 0.0) {
                    foreach ($open as $pipe) {
                        fclose($pipe);
                    }
                    proc_terminate($proc);
                    proc_close($proc);
                    throw new TimeoutError(
                        "comb timed out after {$timeoutMs}ms",
                        $this->identity,
                    );
                }
                $sec = (int) floor($remaining);
                $usec = (int) (($remaining - $sec) * 1_000_000);
            }

            $read = array_values($open);
            $write = null;
            $except = null;
            $ready = @stream_select($read, $write, $except, $sec, $usec);
            if ($ready === false) {
                continue;
            }
            if ($ready === 0) {
                continue;
            }

            foreach ($read as $stream) {
                $chunk = fread($stream, 65536);
                if ($chunk !== false && $chunk !== '') {
                    if ($stream === $pipes[1]) {
                        $stdout .= $chunk;
                    } else {
                        $stderr .= $chunk;
                    }
                }
                if (feof($stream)) {
                    $idx = $stream === $pipes[1] ? 1 : 2;
                    fclose($stream);
                    unset($open[$idx]);
                }
            }
        }

        $code = proc_close($proc);
        $stderr = preg_replace('/\x1b\[[0-9;]*m/', '', $stderr) ?? $stderr;

        return ['code' => $code, 'stdout' => $stdout, 'stderr' => $stderr];
    }

    /** @return list<string> */
    private function socketArgs(): array
    {
        $sock = $this->socketPath;
        if ($sock === null || $sock === '') {
            $envSock = getenv('BEACHCOMBER_SOCKET');
            $sock = ($envSock !== false && $envSock !== '') ? $envSock : null;
        }
        $args = [];
        if ($sock !== null) {
            $args[] = '--socket';
            $args[] = $sock;
        }
        if ($this->autostart === false) {
            $args[] = '--no-autostart';
        }

        return $args;
    }

    /** @return list<string> */
    private function execArgs(): array
    {
        return $this->exec ? [] : ['--no-exec'];
    }

    /**
     * @param array<string, string>|null $env
     * @return list<string>
     */
    private function colourArgs(?array $env): array
    {
        if ($env !== null) {
            $noColor = ($env['NO_COLOR'] ?? '') !== '';
        } else {
            $envVal = getenv('NO_COLOR');
            $noColor = ($envVal !== false && $envVal !== '');
        }

        return ['--color', $noColor ? 'never' : 'always'];
    }

    /** @return list<string> */
    private static function pathArgs(?string $path): array
    {
        return $path === null ? ['--global'] : ['--path', $path];
    }

    private function effectiveTimeoutMs(?string $wait): ?int
    {
        if ($wait === 'forever') {
            return null;
        }
        if ($this->timeoutMs === null) {
            return null;
        }
        if ($wait === null) {
            return $this->timeoutMs;
        }

        $waitMs = self::parseDurationMs($wait);

        return $waitMs === null ? $this->timeoutMs : ($this->timeoutMs + $waitMs);
    }

    private static function parseDurationMs(string $s): ?int
    {
        if ($s === '0') {
            return 0;
        }
        if (preg_match('/^(\d+)\s*(ms|s|m)$/', trim($s), $m) !== 1) {
            return null;
        }
        $n = (int) $m[1];

        return match ($m[2]) {
            'ms' => $n,
            's' => $n * 1000,
            'm' => $n * 60_000,
        };
    }

    private static function resolveCombBin(): string
    {
        $bin = getenv('COMB_BIN');
        if ($bin !== false && $bin !== '') {
            return $bin;
        }

        return Discovery::findExecutableOnPath('comb') ?? 'comb';
    }

    private static function decodeJson(string $json, ?string $identity = null): mixed
    {
        try {
            return json_decode($json, true, 512, JSON_THROW_ON_ERROR);
        } catch (JsonException $e) {
            throw new ParseError('failed to decode JSON output from comb: ' . $e->getMessage(), $identity, $e);
        }
    }
}
