<?php

declare(strict_types=1);

namespace Beachcomber;

/**
 * Shared-library discovery implementing `docs/sdk-api.md` ("Library discovery")
 * and `sdks/discovery.json`:
 *
 * 1. `$BEACHCOMBER_LIB`, when set and non-empty (then the sole candidate).
 * 2. `<dir>/../lib/<lib>`, where `<dir>` is the directory of the first
 *    executable `comb` on `$PATH`, with symlinks resolved.
 * 3. `<lib>` bare (system dynamic loader).
 */
final class Discovery
{
    public static function libraryFilename(?string $osFamily = null): string
    {
        $family = $osFamily ?? PHP_OS_FAMILY;

        return $family === 'Darwin' ? 'libbeachcomber.dylib' : 'libbeachcomber.so';
    }

    /**
     * Compute the ordered list of candidate paths to try loading.
     *
     * @return list<string>
     */
    public static function candidates(
        ?string $libEnv = null,
        ?string $pathEnv = null,
        ?string $osFamily = null,
    ): array {
        if ($libEnv === null) {
            $envVal = getenv('BEACHCOMBER_LIB');
            $libEnv = $envVal === false ? '' : $envVal;
        }

        if ($libEnv !== '') {
            return [$libEnv];
        }

        $libName = self::libraryFilename($osFamily);
        $candidates = [];

        if ($pathEnv === null) {
            $envPath = getenv('PATH');
            $pathEnv = $envPath === false ? '' : $envPath;
        }

        $combPath = self::findExecutableOnPath('comb', $pathEnv);
        if ($combPath !== null) {
            $resolved = realpath($combPath);
            if ($resolved !== false) {
                $prefix = dirname(dirname($resolved));
                $candidates[] = rtrim($prefix, DIRECTORY_SEPARATOR) . DIRECTORY_SEPARATOR . 'lib' . DIRECTORY_SEPARATOR . $libName;
            }
        }

        $candidates[] = $libName;

        return $candidates;
    }

    /**
     * Find the first executable file named `$name` on `$pathEnv`.
     */
    public static function findExecutableOnPath(string $name, ?string $pathEnv = null): ?string
    {
        if (str_contains($name, DIRECTORY_SEPARATOR)) {
            return (is_file($name) && is_executable($name)) ? $name : null;
        }

        if ($pathEnv === null) {
            $envPath = getenv('PATH');
            $pathEnv = $envPath === false ? '' : $envPath;
        }

        foreach (explode(PATH_SEPARATOR, $pathEnv) as $dir) {
            if ($dir === '') {
                continue;
            }
            $candidate = rtrim($dir, DIRECTORY_SEPARATOR) . DIRECTORY_SEPARATOR . $name;
            if (is_file($candidate) && is_executable($candidate)) {
                return $candidate;
            }
        }

        return null;
    }
}
