<?php

declare(strict_types=1);

namespace Beachcomber\Tests;

use Beachcomber\Client;
use Beachcomber\Exception\BusyError;
use Beachcomber\Exception\CombError;
use Beachcomber\Exception\ConnectionFailedError;
use Beachcomber\Exception\DaemonNotRunningError;
use Beachcomber\Exception\IoError;
use Beachcomber\Exception\LibraryNotFoundError;
use Beachcomber\Exception\LibrarySymbolError;
use Beachcomber\Exception\PanicError;
use Beachcomber\Exception\ParseError;
use Beachcomber\Exception\ProtocolMismatchError;
use Beachcomber\Exception\ServerError;
use Beachcomber\Exception\TimeoutError;
use Beachcomber\Exception\UnsupportedError;
use Beachcomber\Session;
use Beachcomber\Types\CacheRow;
use Beachcomber\Types\DaemonHealth;
use Beachcomber\Types\HelloInfo;
use Beachcomber\Types\IntrospectResponse;
use Beachcomber\Types\ReaperStatus;
use Beachcomber\Types\Verdict;
use Beachcomber\Types\WatchEvent;
use Beachcomber\WatchStream;
use PHPUnit\Framework\TestCase;
use ReflectionClass;
use ReflectionMethod;
use ReflectionProperty;

/**
 * Verifies that the PHP SDK's public API surface matches `sdks/api.json`.
 */
final class ApiSurfaceTest extends TestCase
{
    /** @var array<string, mixed> */
    private array $spec;

    protected function setUp(): void
    {
        $path = dirname(__DIR__, 2) . '/api.json';
        $this->assertFileExists($path);
        $decoded = json_decode((string) file_get_contents($path), true, 512, JSON_THROW_ON_ERROR);
        $this->assertIsArray($decoded);
        $this->spec = $decoded;
    }

    private static function toCamel(string $snake): string
    {
        return lcfirst(str_replace(' ', '', ucwords(str_replace('_', ' ', $snake))));
    }

    public function testClientOptionsAndMethods(): void
    {
        $ref = new ReflectionClass(Client::class);
        $ctor = $ref->getConstructor();
        $this->assertNotNull($ctor);

        $actualOptions = array_map(
            static fn (\ReflectionParameter $p): string => $p->getName(),
            $ctor->getParameters(),
        );
        $expectedOptions = array_map(self::toCamel(...), $this->spec['client']['options']);
        $this->assertSame($expectedOptions, $actualOptions);

        $publicMethods = array_values(array_filter(
            array_map(static fn (ReflectionMethod $m): string => $m->getName(), $ref->getMethods(ReflectionMethod::IS_PUBLIC)),
            static fn (string $n): bool => !str_starts_with($n, '__'),
        ));
        $expectedMethods = array_map(
            self::toCamel(...),
            array_merge($this->spec['client']['methods'], $this->spec['tiered_client']['methods']),
        );
        sort($publicMethods);
        sort($expectedMethods);
        $this->assertSame($expectedMethods, $publicMethods);
    }

    public function testSessionMethods(): void
    {
        $ref = new ReflectionClass(Session::class);
        $publicMethods = array_values(array_filter(
            array_map(static fn (ReflectionMethod $m): string => $m->getName(), $ref->getMethods(ReflectionMethod::IS_PUBLIC)),
            static fn (string $n): bool => !str_starts_with($n, '__'),
        ));
        $expected = array_map(self::toCamel(...), $this->spec['session']['methods']);
        sort($publicMethods);
        sort($expected);
        $this->assertSame($expected, $publicMethods);
    }

    public function testWatchStreamMethods(): void
    {
        $ref = new ReflectionClass(WatchStream::class);
        $this->assertTrue($ref->implementsInterface(\Iterator::class));

        $expected = array_map(self::toCamel(...), $this->spec['watch_stream']['methods']);
        foreach ($expected as $method) {
            $this->assertTrue($ref->hasMethod($method), "WatchStream missing method {$method}");
            $this->assertTrue($ref->getMethod($method)->isPublic());
        }
    }

    public function testTypedDtoShapes(): void
    {
        $map = [
            'cache_row' => CacheRow::class,
            'hello_info' => HelloInfo::class,
            'daemon_health' => DaemonHealth::class,
            'reaper_status' => ReaperStatus::class,
            'verdict' => Verdict::class,
            'introspect_response' => IntrospectResponse::class,
            'watch_event' => WatchEvent::class,
        ];

        foreach ($map as $key => $class) {
            $ref = new ReflectionClass($class);
            $actual = array_map(
                static fn (ReflectionProperty $p): string => $p->getName(),
                $ref->getProperties(ReflectionProperty::IS_PUBLIC),
            );
            $expected = array_map(self::toCamel(...), $this->spec['types'][$key]);
            $this->assertSame($expected, $actual, "DTO {$class} fields do not match sdks/api.json[types][{$key}]");
        }
    }

    public function testErrorFieldsAndKinds(): void
    {
        $base = new ReflectionClass(CombError::class);
        $this->assertTrue($base->hasProperty('kind'));
        $this->assertTrue($base->hasProperty('libraryVersion'));
        $this->assertTrue($base->hasMethod('getMessage'));

        $kindClasses = [
            'daemon_not_running' => DaemonNotRunningError::class,
            'connection_failed' => ConnectionFailedError::class,
            'io_error' => IoError::class,
            'parse_error' => ParseError::class,
            'server_error' => ServerError::class,
            'timeout' => TimeoutError::class,
            'protocol_mismatch' => ProtocolMismatchError::class,
            'busy' => BusyError::class,
            'panic' => PanicError::class,
            'library_not_found' => LibraryNotFoundError::class,
            'library_symbol' => LibrarySymbolError::class,
            'unsupported' => UnsupportedError::class,
        ];

        $this->assertSame($this->spec['error_kinds'], array_keys($kindClasses));

        foreach ($kindClasses as $slug => $class) {
            $err = CombError::fromEnvelope($slug, 'boom', '0.13.0');
            $this->assertInstanceOf($class, $err);
            $this->assertSame($slug, $err->kind);
            $this->assertSame('boom', $err->getMessage());
            $this->assertSame('0.13.0', $err->libraryVersion);
        }
    }
}
