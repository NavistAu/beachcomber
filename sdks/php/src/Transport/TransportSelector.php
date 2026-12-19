<?php

declare(strict_types=1);

namespace Beachcomber\Transport;

use FFI;
use FFI\Exception as FfiException;

/**
 * Decides whether to use the native FFI transport or the `comb` subprocess
 * fallback.
 *
 * Invariant: `subprocess` is selected ONLY when `ext-ffi` is unavailable or
 * blocked by `ffi.enable` in the current SAPI (or explicitly forced via
 * `BEACHCOMBER_PHP_TRANSPORT=subprocess` for testing). When FFI is available,
 * a missing or broken `libbeachcomber` fails loudly with `LibraryNotFoundError`
 * rather than silently downgrading.
 */
final class TransportSelector
{
    /**
     * @return 'ffi'|'subprocess'
     */
    public static function select(): string
    {
        $override = getenv('BEACHCOMBER_PHP_TRANSPORT');
        if ($override === 'subprocess') {
            return 'subprocess';
        }
        if ($override === 'ffi') {
            return 'ffi';
        }

        if (!extension_loaded('ffi')) {
            return 'subprocess';
        }

        // If the user preloaded `resources/beachcomber-ffi.h` via OPcache, FFI works even in FPM.
        try {
            FFI::scope('beachcomber');
            return 'ffi';
        } catch (FfiException) {
            // Not preloaded — fall through to ffi.enable check.
        }

        $enable = strtolower(trim((string) ini_get('ffi.enable')));
        if ($enable === '1' || $enable === 'true' || $enable === 'on') {
            return 'ffi';
        }

        if ($enable === 'preload' && in_array(PHP_SAPI, ['cli', 'phpdbg'], true)) {
            return 'ffi';
        }

        return 'subprocess';
    }
}
