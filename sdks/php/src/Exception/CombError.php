<?php

declare(strict_types=1);

namespace Beachcomber\Exception;

use RuntimeException;
use Throwable;

/**
 * Base exception for every error raised by the beachcomber PHP SDK.
 *
 * `$kind` is a stable, machine-readable slug from `sdks/api.json`.
 * `$libraryVersion` is the `bc_version()` (or transport identity) that raised it,
 * kept separate from `$message`.
 */
class CombError extends RuntimeException
{
    public readonly string $kind;
    public readonly ?string $libraryVersion;

    public function __construct(
        string $message,
        string $kind,
        ?string $libraryVersion = null,
        ?Throwable $previous = null,
    ) {
        parent::__construct($message, 0, $previous);
        $this->kind = $kind;
        $this->libraryVersion = $libraryVersion;
    }

    /**
     * Construct the concrete subclass for an ABI error envelope `{kind, message}`.
     */
    public static function fromEnvelope(string $kind, string $message, ?string $libraryVersion = null): self
    {
        return match ($kind) {
            'daemon_not_running' => new DaemonNotRunningError($message, $libraryVersion),
            'connection_failed' => new ConnectionFailedError($message, $libraryVersion),
            'io_error' => new IoError($message, $libraryVersion),
            'parse_error' => new ParseError($message, $libraryVersion),
            'server_error' => new ServerError($message, $libraryVersion),
            'timeout' => new TimeoutError($message, $libraryVersion),
            'protocol_mismatch' => new ProtocolMismatchError($message, $libraryVersion),
            'busy' => new BusyError($message, $libraryVersion),
            'panic' => new PanicError($message, $libraryVersion),
            'library_not_found' => new LibraryNotFoundError($message, $libraryVersion),
            'library_symbol' => new LibrarySymbolError($message, $libraryVersion),
            'unsupported' => new UnsupportedError($message, $libraryVersion),
            default => new self($message, $kind, $libraryVersion),
        };
    }
}
