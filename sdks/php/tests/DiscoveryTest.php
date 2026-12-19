<?php

declare(strict_types=1);

namespace Beachcomber\Tests;

use Beachcomber\Discovery;
use PHPUnit\Framework\TestCase;

/**
 * Runs every case in `sdks/discovery.json` against `Discovery::candidates()`.
 */
final class DiscoveryTest extends TestCase
{
    public function testDiscoveryFixtures(): void
    {
        $fixturePath = dirname(__DIR__, 2) . '/discovery.json';
        $this->assertFileExists($fixturePath);
        $spec = json_decode((string) file_get_contents($fixturePath), true, 512, JSON_THROW_ON_ERROR);
        $lib = Discovery::libraryFilename();

        foreach ($spec['cases'] as $case) {
            $tmp = sys_get_temp_dir() . '/bc-php-discovery-' . bin2hex(random_bytes(6));
            mkdir($tmp, 0755, true);
            $root = realpath($tmp);
            $this->assertNotFalse($root);

            try {
                // Create regular files and directories first, then symlinks.
                $symlinks = [];
                foreach ($case['tree'] as $rel => $kind) {
                    $relResolved = str_replace('{lib}', $lib, $rel);
                    $full = $root . '/' . $relResolved;
                    $dir = dirname($full);
                    if (!is_dir($dir)) {
                        mkdir($dir, 0755, true);
                    }
                    if (str_starts_with($kind, '-> ')) {
                        $symlinks[$full] = substr($kind, 3);
                    } else {
                        file_put_contents($full, "#!/bin/sh\n");
                        chmod($full, $kind === 'exe' ? 0755 : 0644);
                    }
                }
                foreach ($symlinks as $link => $target) {
                    symlink($target, $link);
                }

                $pathParts = array_map(
                    static fn (string $p): string => str_replace(['{root}', '{lib}'], [$root, $lib], $p),
                    $case['path'],
                );
                $pathEnv = implode(PATH_SEPARATOR, $pathParts);

                $libEnv = array_key_exists('lib_env', $case)
                    ? str_replace(['{root}', '{lib}'], [$root, $lib], (string) $case['lib_env'])
                    : '';

                $expected = array_map(
                    static fn (string $p): string => str_replace(['{root}', '{lib}'], [$root, $lib], $p),
                    $case['expect'],
                );

                $actual = Discovery::candidates(libEnv: $libEnv, pathEnv: $pathEnv);
                $this->assertSame($expected, $actual, "Discovery case '{$case['name']}' failed");
            } finally {
                self::rmrf($root);
            }
        }
    }

    private static function rmrf(string $dir): void
    {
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
            $path = $dir . '/' . $item;
            if (is_link($path) || is_file($path)) {
                unlink($path);
            } elseif (is_dir($path)) {
                self::rmrf($path);
            }
        }
        rmdir($dir);
    }
}
