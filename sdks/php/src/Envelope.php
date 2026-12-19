<?php

declare(strict_types=1);

namespace Beachcomber;

use Beachcomber\Exception\CombError;
use Beachcomber\Exception\ParseError;
use JsonException;

/**
 * Decodes and unwraps JSON envelopes returned by the `libbeachcomber` C ABI
 * and the subprocess transport:
 *
 *   {"ok": true,  "data": <op result>}
 *   {"ok": false, "error": {"kind": "...", "message": "..."}}
 */
final class Envelope
{
    /**
     * Decode a JSON string into an envelope array.
     *
     * @return array<string, mixed>
     */
    public static function decode(string $json, ?string $libraryVersion = null): array
    {
        try {
            $decoded = json_decode($json, true, 512, JSON_THROW_ON_ERROR);
        } catch (JsonException $e) {
            throw new ParseError('failed to decode envelope JSON: ' . $e->getMessage(), $libraryVersion, $e);
        }

        if (!is_array($decoded)) {
            throw new ParseError('envelope is not a JSON object', $libraryVersion);
        }

        return $decoded;
    }

    /**
     * Unwrap an envelope's `data`, throwing the kind's `CombError` on `ok: false`.
     *
     * @param array<string, mixed> $envelope
     */
    public static function unwrap(array $envelope, ?string $libraryVersion = null): mixed
    {
        if (empty($envelope['ok'])) {
            $err = is_array($envelope['error'] ?? null) ? $envelope['error'] : [];
            $kind = is_string($err['kind'] ?? null) ? $err['kind'] : 'server_error';
            $message = is_string($err['message'] ?? null) ? $err['message'] : 'unknown error';
            throw CombError::fromEnvelope($kind, $message, $libraryVersion);
        }

        return $envelope['data'] ?? null;
    }

    /**
     * Decode a JSON string and unwrap it in one step.
     */
    public static function decodeAndUnwrap(string $json, ?string $libraryVersion = null): mixed
    {
        return self::unwrap(self::decode($json, $libraryVersion), $libraryVersion);
    }
}
