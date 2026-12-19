<?php

declare(strict_types=1);

namespace Beachcomber\Transport;

use Beachcomber\Discovery;
use Beachcomber\Envelope;
use Beachcomber\Exception\IoError;
use Beachcomber\Exception\LibraryNotFoundError;
use Beachcomber\Exception\LibrarySymbolError;
use Beachcomber\Exception\ParseError;
use Beachcomber\Parse;
use Beachcomber\Types\CacheRow;
use Beachcomber\Types\HelloInfo;
use Beachcomber\Types\IntrospectResponse;
use FFI;
use FFI\CData;
use FFI\Exception as FfiException;
use JsonException;

/**
 * Native C-ABI transport binding `libbeachcomber.{dylib,so}` via PHP `ext-ffi`.
 *
 * Caller-owned string return types are declared as `void *` rather than `char *`
 * because PHP's `ext-ffi` automatically converts `char *` return values into
 * PHP strings and discards the underlying pointer, which would prevent calling
 * `bc_string_free` and leak memory.
 */
final class FfiTransport implements TransportInterface
{
    private const CDEF = <<<'C'
typedef struct BcClient BcClient;
typedef struct BcSession BcSession;
typedef struct BcWatch BcWatch;

const char *bc_version(void);
void *bc_socket_path(void);

BcClient *bc_client_new(const char *options_json);
void bc_client_free(BcClient *client);

void *bc_put(BcClient *client, const char *key, const char *json_data, const char *ttl, const char *path, _Bool persist);
void *bc_refresh(BcClient *client, const char *key, const char *path);
void *bc_status(BcClient *client);
void *bc_introspect(BcClient *client, const char *subject, const char *options_json);
void *bc_hello(BcClient *client);
void *bc_get(BcClient *client, const char *key, const char *cwd, const char *env_json, const char *options_json);
void *bc_eval(BcClient *client, const char *template_str, const char *cwd, const char *env_json);
void *bc_io(BcClient *client, const char *put_key, const char *get_key, const char *json_input, const char *cwd, const char *env_json, const char *options_json);

BcSession *bc_session_open(BcClient *client);
void bc_session_close(BcSession *session);
void *bc_session_get(BcSession *session, const char *key, const char *cwd, const char *env_json, const char *options_json);
void *bc_session_put(BcSession *session, const char *key, const char *json_data, const char *ttl, const char *path, _Bool persist);
void *bc_session_io(BcSession *session, const char *put_key, const char *get_key, const char *json_input, const char *cwd, const char *env_json, const char *options_json);
void *bc_session_refresh(BcSession *session, const char *key, const char *path);
void *bc_session_set_context(BcSession *session, const char *path);

BcWatch *bc_watch_open(BcClient *client, const char *key, const char *cwd, const char *env_json);
void *bc_watch_next(BcWatch *w, int32_t timeout_ms);
void bc_watch_cancel(BcWatch *w);
void bc_watch_free(BcWatch *w);

void bc_string_free(void *ptr);
C;

    private FFI $ffi;
    private ?CData $handle;
    private ?string $libraryVersion;
    private bool $closed = false;

    /**
     * @param array<string, mixed> $options
     */
    public function __construct(array $options = [])
    {
        $this->ffi = self::loadLibrary();
        $this->libraryVersion = $this->readVersion();

        $optionsJson = null;
        if ($options !== []) {
            $optionsJson = self::encodeJsonObject($options, $this->libraryVersion);
        }

        $this->handle = $this->callFfi(fn (): ?CData => $this->ffi->bc_client_new($optionsJson));
    }

    public function __destruct()
    {
        $this->close();
    }

    public function name(): string
    {
        return 'ffi';
    }

    public function ffi(): FFI
    {
        return $this->ffi;
    }

    public function libraryVersion(): ?string
    {
        return $this->libraryVersion;
    }

    public function get(
        string $key,
        ?string $cwd,
        ?array $env,
        ?bool $force,
        ?string $wait,
    ): mixed {
        $handle = $this->requireHandle();
        $envJson = self::encodeEnv($env, $this->libraryVersion);
        $optsJson = self::encodeGetOptions($force, $wait, $this->libraryVersion);

        return $this->callEnvelope(fn (): ?CData => $this->ffi->bc_get($handle, $key, $cwd, $envJson, $optsJson));
    }

    public function eval(string $template, ?string $cwd, ?array $env): mixed
    {
        $handle = $this->requireHandle();
        $envJson = self::encodeEnv($env, $this->libraryVersion);

        return $this->callEnvelope(fn (): ?CData => $this->ffi->bc_eval($handle, $template, $cwd, $envJson));
    }

    public function watch(string $key, ?string $cwd, ?array $env): WatchHandleInterface
    {
        $handle = $this->requireHandle();
        $envJson = self::encodeEnv($env, $this->libraryVersion);
        $watchHandle = $this->callFfi(fn (): ?CData => $this->ffi->bc_watch_open($handle, $key, $cwd, $envJson));
        if ($watchHandle === null) {
            throw new IoError('bc_watch_open returned NULL', $this->libraryVersion);
        }

        return new FfiWatchStream($this, $watchHandle);
    }

    public function put(
        string $key,
        mixed $data,
        ?string $ttl,
        ?string $path,
        ?bool $persist,
    ): void {
        $handle = $this->requireHandle();
        $jsonData = self::encodeJsonValue($data, $this->libraryVersion);

        $this->callEnvelope(
            fn (): ?CData => $this->ffi->bc_put($handle, $key, $jsonData, $ttl, $path, (bool) ($persist ?? false)),
        );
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
        $handle = $this->requireHandle();
        $jsonInput = is_string($input) ? $input : self::encodeJsonValue($input, $this->libraryVersion);
        $envJson = self::encodeEnv($env, $this->libraryVersion);
        $optsJson = self::encodeIoOptions($force, $wait, $ttl, $persist, $this->libraryVersion);

        return $this->callEnvelope(
            fn (): ?CData => $this->ffi->bc_io($handle, $putKey, $getKey, $jsonInput, $cwd, $envJson, $optsJson),
        );
    }

    public function refresh(string $key, ?string $path): void
    {
        $handle = $this->requireHandle();
        $this->callEnvelope(fn (): ?CData => $this->ffi->bc_refresh($handle, $key, $path));
    }

    /** @return list<CacheRow> */
    public function status(): array
    {
        $handle = $this->requireHandle();
        $data = $this->callEnvelope(fn (): ?CData => $this->ffi->bc_status($handle));

        return Parse::cacheRows($data, $this->libraryVersion);
    }

    public function hello(): HelloInfo
    {
        $handle = $this->requireHandle();
        $data = $this->callEnvelope(fn (): ?CData => $this->ffi->bc_hello($handle));

        return Parse::hello($data);
    }

    public function introspect(string $subject, ?int $durationSecs): IntrospectResponse
    {
        $handle = $this->requireHandle();
        $optsJson = $durationSecs !== null
            ? self::encodeJsonObject(['duration_secs' => $durationSecs], $this->libraryVersion)
            : null;
        $data = $this->callEnvelope(fn (): ?CData => $this->ffi->bc_introspect($handle, $subject, $optsJson));

        return Parse::introspect($subject, $data);
    }

    public function session(): SessionHandleInterface
    {
        $handle = $this->requireHandle();
        $sessionHandle = $this->callFfi(fn (): ?CData => $this->ffi->bc_session_open($handle));
        if ($sessionHandle === null) {
            throw new IoError('bc_session_open returned NULL', $this->libraryVersion);
        }

        return new FfiSession($this, $sessionHandle);
    }

    public function close(): void
    {
        if ($this->closed) {
            return;
        }
        $this->closed = true;
        if ($this->handle !== null) {
            $handle = $this->handle;
            $this->handle = null;
            $this->ffi->bc_client_free($handle);
        }
    }

    /**
     * Invoke an ABI function returning a caller-owned `void *` JSON envelope,
     * free the native string, and unwrap the envelope.
     *
     * @param callable(): (?CData) $fn
     */
    public function callEnvelope(callable $fn): mixed
    {
        $json = $this->callOwnedString($fn);

        return Envelope::decodeAndUnwrap($json, $this->libraryVersion);
    }

    /**
     * Invoke an ABI function returning a caller-owned `void *` C string and free it.
     *
     * @param callable(): (?CData) $fn
     */
    public function callOwnedString(callable $fn): string
    {
        $ptr = $this->callFfi($fn);
        if ($ptr === null) {
            throw new IoError('ABI function returned NULL string pointer', $this->libraryVersion);
        }

        try {
            return FFI::string($this->ffi->cast('char *', $ptr));
        } finally {
            $this->ffi->bc_string_free($ptr);
        }
    }

    /**
     * @template T
     * @param callable(): T $fn
     * @return T
     */
    public function callFfi(callable $fn): mixed
    {
        try {
            return $fn();
        } catch (FfiException $e) {
            throw new LibrarySymbolError($e->getMessage(), $this->libraryVersion, $e);
        }
    }

    /**
     * @param array<string, string>|null $env
     */
    public static function encodeEnv(?array $env, ?string $libraryVersion = null): ?string
    {
        if ($env === null) {
            return null;
        }

        return self::encodeJsonObject($env, $libraryVersion);
    }

    public static function encodeGetOptions(?bool $force, ?string $wait, ?string $libraryVersion = null): ?string
    {
        $opts = [];
        if ($force !== null) {
            $opts['force'] = $force;
        }
        if ($wait !== null) {
            $opts['wait'] = $wait;
        }

        return $opts === [] ? null : self::encodeJsonObject($opts, $libraryVersion);
    }

    public static function encodeIoOptions(
        ?bool $force,
        ?string $wait,
        ?string $ttl,
        ?bool $persist,
        ?string $libraryVersion = null,
    ): ?string {
        $opts = [];
        if ($force !== null) {
            $opts['force'] = $force;
        }
        if ($wait !== null) {
            $opts['wait'] = $wait;
        }
        if ($ttl !== null) {
            $opts['ttl'] = $ttl;
        }
        if ($persist !== null) {
            $opts['persist'] = $persist;
        }

        return $opts === [] ? null : self::encodeJsonObject($opts, $libraryVersion);
    }

    public static function encodeJsonValue(mixed $value, ?string $libraryVersion = null): string
    {
        try {
            return json_encode($value, JSON_THROW_ON_ERROR);
        } catch (JsonException $e) {
            throw new ParseError('failed to encode JSON value: ' . $e->getMessage(), $libraryVersion, $e);
        }
    }

    /**
     * @param array<string, mixed> $map
     */
    public static function encodeJsonObject(array $map, ?string $libraryVersion = null): string
    {
        try {
            return json_encode($map === [] ? new \stdClass() : $map, JSON_THROW_ON_ERROR);
        } catch (JsonException $e) {
            throw new ParseError('failed to encode JSON object: ' . $e->getMessage(), $libraryVersion, $e);
        }
    }

    private function requireHandle(): CData
    {
        if ($this->closed || $this->handle === null) {
            throw new IoError('the client is closed', $this->libraryVersion);
        }

        return $this->handle;
    }

    private function readVersion(): ?string
    {
        try {
            $ver = $this->ffi->bc_version();
            return is_string($ver) ? $ver : null;
        } catch (FfiException) {
            return null;
        }
    }

    private static function loadLibrary(): FFI
    {
        // Try OPcache-preloaded scope first (unless BEACHCOMBER_LIB explicitly overrides).
        $libEnv = getenv('BEACHCOMBER_LIB');
        if ($libEnv === false || $libEnv === '') {
            try {
                return FFI::scope('beachcomber');
            } catch (FfiException) {
                // Not preloaded — proceed with dynamic discovery.
            }
        }

        $candidates = Discovery::candidates();
        $errors = [];

        foreach ($candidates as $candidate) {
            try {
                return FFI::cdef(self::CDEF, $candidate);
            } catch (FfiException $e) {
                $errors[] = sprintf('%s (%s)', $candidate, $e->getMessage());
            }
        }

        throw new LibraryNotFoundError(
            'could not load libbeachcomber; tried: ' . implode('; ', $errors),
        );
    }
}
