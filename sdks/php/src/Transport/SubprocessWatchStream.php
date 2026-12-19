<?php

declare(strict_types=1);

namespace Beachcomber\Transport;

use Beachcomber\Envelope;
use Beachcomber\Exception\IoError;
use Beachcomber\Exception\LibraryNotFoundError;
use Beachcomber\Exception\ParseError;
use Beachcomber\Exception\TimeoutError;
use Beachcomber\Parse;
use Beachcomber\Types\WatchEvent;
use JsonException;

/**
 * Long-lived `comb watch -f json` child process driven by non-blocking
 * `stream_select()` reads.
 */
final class SubprocessWatchStream implements WatchHandleInterface
{
    /** @var resource|null */
    private mixed $proc = null;
    /** @var resource|null */
    private mixed $stdout = null;
    /** @var resource|null */
    private mixed $stderr = null;

    /** @var list<string> */
    private array $lines = [];
    private string $partial = '';
    private string $stderrBuf = '';
    private bool $closed = false;
    private bool $cancelled = false;
    private bool $eof = false;
    private ?int $exitCode = null;

    /**
     * @param list<string> $cmd
     * @param array<string, string>|null $env
     */
    public function __construct(
        array $cmd,
        ?array $env,
        private readonly string $key,
        private readonly string $identity,
    ) {
        $combBin = $cmd[0];
        if (!is_file($combBin) || !is_executable($combBin)) {
            throw new LibraryNotFoundError(
                "failed to spawn '{$combBin}': executable not found",
                $this->identity,
            );
        }

        $descriptors = [
            0 => ['pipe', 'r'],
            1 => ['pipe', 'w'],
            2 => ['pipe', 'w'],
        ];

        $proc = @proc_open($cmd, $descriptors, $pipes, null, $env);
        if (!is_resource($proc)) {
            throw new IoError("failed to spawn '{$combBin}'", $this->identity);
        }

        fclose($pipes[0]);
        stream_set_blocking($pipes[1], false);
        stream_set_blocking($pipes[2], false);

        $this->proc = $proc;
        $this->stdout = $pipes[1];
        $this->stderr = $pipes[2];
    }

    public function __destruct()
    {
        $this->close();
    }

    public function nextEvent(?int $timeoutMs): ?WatchEvent
    {
        if ($this->closed || $this->cancelled) {
            return null;
        }

        $deadline = ($timeoutMs !== null && $timeoutMs >= 0)
            ? (microtime(true) + ($timeoutMs / 1000.0))
            : null;

        while (true) {
            if ($this->lines !== []) {
                $line = array_shift($this->lines);

                return $this->parseLine($line);
            }

            if ($this->eof) {
                return $this->handleEof();
            }

            $read = [];
            if (is_resource($this->stdout)) {
                $read[] = $this->stdout;
            }
            if (is_resource($this->stderr)) {
                $read[] = $this->stderr;
            }

            if ($read === []) {
                $this->eof = true;
                return $this->handleEof();
            }

            $sec = null;
            $usec = 0;
            if ($deadline !== null) {
                $remaining = $deadline - microtime(true);
                if ($remaining <= 0.0) {
                    // Drain any buffered data once before timing out.
                    $this->drainNonBlocking();
                    if ($this->lines !== []) {
                        return $this->parseLine(array_shift($this->lines));
                    }
                    if ($this->eof) {
                        return $this->handleEof();
                    }
                    throw new TimeoutError('watch next_event timed out', $this->identity);
                }
                $sec = (int) floor($remaining);
                $usec = (int) (($remaining - $sec) * 1_000_000);
            }

            $write = null;
            $except = null;
            $ready = @stream_select($read, $write, $except, $sec, $usec);
            if ($ready === false) {
                continue;
            }
            if ($ready === 0) {
                if ($deadline !== null) {
                    throw new TimeoutError('watch next_event timed out', $this->identity);
                }
                continue;
            }

            foreach ($read as $stream) {
                $chunk = fread($stream, 65536);
                if ($chunk !== false && $chunk !== '') {
                    if ($stream === $this->stdout) {
                        $this->ingestStdout($chunk);
                    } else {
                        $this->stderrBuf .= $chunk;
                    }
                }
                if (feof($stream)) {
                    if ($stream === $this->stdout) {
                        fclose($this->stdout);
                        $this->stdout = null;
                        if (trim($this->partial) !== '') {
                            $this->lines[] = trim($this->partial);
                            $this->partial = '';
                        }
                        $this->eof = true;
                    } elseif ($stream === $this->stderr) {
                        fclose($this->stderr);
                        $this->stderr = null;
                    }
                }
            }
        }
    }

    public function cancel(): void
    {
        if ($this->cancelled || $this->closed) {
            return;
        }
        $this->cancelled = true;
        $this->terminateChild();
    }

    public function close(): void
    {
        if ($this->closed) {
            return;
        }
        $this->closed = true;
        $this->cancelled = true;
        $this->terminateChild();
    }

    private function drainNonBlocking(): void
    {
        if (is_resource($this->stdout)) {
            $chunk = fread($this->stdout, 65536);
            if ($chunk !== false && $chunk !== '') {
                $this->ingestStdout($chunk);
            }
            if (feof($this->stdout)) {
                fclose($this->stdout);
                $this->stdout = null;
                $this->eof = true;
            }
        }
        if (is_resource($this->stderr)) {
            $chunk = fread($this->stderr, 65536);
            if ($chunk !== false && $chunk !== '') {
                $this->stderrBuf .= $chunk;
            }
            if (feof($this->stderr)) {
                fclose($this->stderr);
                $this->stderr = null;
            }
        }
    }

    private function ingestStdout(string $chunk): void
    {
        $this->partial .= $chunk;
        while (($nl = strpos($this->partial, "\n")) !== false) {
            $line = trim(substr($this->partial, 0, $nl));
            $this->partial = substr($this->partial, $nl + 1);
            if ($line !== '') {
                $this->lines[] = $line;
            }
        }
    }

    private function parseLine(string $line): WatchEvent
    {
        try {
            $data = json_decode($line, true, 512, JSON_THROW_ON_ERROR);
        } catch (JsonException $e) {
            throw new ParseError('failed to decode watch frame: ' . $e->getMessage(), $this->identity, $e);
        }

        return Parse::watchEvent($data);
    }

    private function handleEof(): ?WatchEvent
    {
        if (is_resource($this->stderr)) {
            stream_set_blocking($this->stderr, true);
            $rest = stream_get_contents($this->stderr);
            if ($rest !== false) {
                $this->stderrBuf .= $rest;
            }
            fclose($this->stderr);
            $this->stderr = null;
        }

        if ($this->exitCode === null && is_resource($this->proc)) {
            $this->exitCode = proc_close($this->proc);
            $this->proc = null;
        }

        if ($this->cancelled || $this->exitCode === 0 || $this->exitCode === null) {
            return null;
        }

        $env = SubprocessTransport::getEnvelope($this->key, $this->exitCode, '', $this->stderrBuf);
        Envelope::unwrap($env, $this->identity);

        return null;
    }

    private function terminateChild(): void
    {
        if (is_resource($this->stdout)) {
            fclose($this->stdout);
            $this->stdout = null;
        }
        if (is_resource($this->stderr)) {
            fclose($this->stderr);
            $this->stderr = null;
        }
        if (is_resource($this->proc)) {
            proc_terminate($this->proc);
            $this->exitCode = proc_close($this->proc);
            $this->proc = null;
        }
    }
}
