<?php

declare(strict_types=1);

namespace Beachcomber\Tests;

use Beachcomber\Client;
use Beachcomber\Exception\IoError;
use Beachcomber\Exception\LibraryNotFoundError;
use Beachcomber\Exception\TimeoutError;
use Beachcomber\Types\CacheRow;
use Beachcomber\Types\DaemonHealth;
use Beachcomber\Types\HelloInfo;
use Beachcomber\Types\IntrospectResponse;
use Beachcomber\Types\WatchEvent;
use PHPUnit\Framework\Attributes\DataProvider;
use PHPUnit\Framework\TestCase;

/**
 * End-to-end tests against a live `comb daemon` on a temporary Unix socket,
 * exercising both the `ffi` and `subprocess` transports.
 */
final class IntegrationTest extends TestCase
{
    private ?string $combBin = null;
    private ?string $libPath = null;
    private ?string $tmpDir = null;
    private ?string $socketPath = null;
    /** @var resource|null */
    private mixed $daemonProc = null;

    protected function setUp(): void
    {
        $repoRoot = dirname(__DIR__, 3);
        $comb = getenv('COMB_BIN');
        if ($comb === false || $comb === '') {
            $comb = $repoRoot . '/target/debug/comb';
        }
        $lib = getenv('BEACHCOMBER_LIB');
        if ($lib === false || $lib === '') {
            $ext = PHP_OS_FAMILY === 'Darwin' ? 'dylib' : 'so';
            $lib = $repoRoot . '/target/debug/libbeachcomber.' . $ext;
        }

        if (!is_executable($comb) || !is_file($lib)) {
            $this->markTestSkipped("comb ({$comb}) or libbeachcomber ({$lib}) not built; set COMB_BIN and BEACHCOMBER_LIB");
        }

        $this->combBin = $comb;
        $this->libPath = $lib;
        putenv('COMB_BIN=' . $comb);
        putenv('BEACHCOMBER_LIB=' . $lib);

        $baseTmp = is_dir('/tmp') && is_writable('/tmp') ? '/tmp' : sys_get_temp_dir();
        $this->tmpDir = $baseTmp . '/bc-php-int-' . bin2hex(random_bytes(6));
        mkdir($this->tmpDir, 0755, true);
        $this->socketPath = $this->tmpDir . '/sock';

        $env = [
            'PATH' => (string) getenv('PATH'),
            'BEACHCOMBER_SOCKET' => $this->socketPath,
            'HOME' => $this->tmpDir,
            'XDG_CONFIG_HOME' => $this->tmpDir,
            'XDG_STATE_HOME' => $this->tmpDir . '/.local/state',
        ];
        $descriptors = [
            0 => ['file', '/dev/null', 'r'],
            1 => ['file', '/dev/null', 'w'],
            2 => ['file', $this->tmpDir . '/daemon.err', 'w'],
            3 => ['pipe', 'w'],
        ];
        $proc = proc_open([$comb, 'daemon', '--socket', $this->socketPath, '--ready-fd', '3'], $descriptors, $pipes, null, $env);
        $this->assertIsResource($proc, 'failed to start comb daemon');
        $this->daemonProc = $proc;

        $readyPipe = $pipes[3];
        stream_set_blocking($readyPipe, false);
        $read = [$readyPipe];
        $write = null;
        $except = null;
        $ready = false;
        if (@stream_select($read, $write, $except, 5, 0) > 0) {
            $line = fgets($readyPipe);
            $ready = ($line === "\n");
        }
        fclose($readyPipe);
        $errOut = is_file($this->tmpDir . '/daemon.err') ? trim((string) file_get_contents($this->tmpDir . '/daemon.err')) : '';
        $this->assertTrue($ready, "comb daemon did not bind {$this->socketPath} within 5s (stderr: {$errOut})");
    }

    protected function tearDown(): void
    {
        putenv('BEACHCOMBER_PHP_TRANSPORT');
        if (is_resource($this->daemonProc)) {
            proc_terminate($this->daemonProc);
            proc_close($this->daemonProc);
            $this->daemonProc = null;
        }
        if ($this->tmpDir !== null && is_dir($this->tmpDir)) {
            self::rmrf($this->tmpDir);
        }
    }

    /** @return array<string, array{0: string}> */
    public static function transportProvider(): array
    {
        return [
            'ffi' => ['ffi'],
            'subprocess' => ['subprocess'],
        ];
    }

    #[DataProvider('transportProvider')]
    public function testPutGetEvalStatusAndDelete(string $transport): void
    {
        putenv('BEACHCOMBER_PHP_TRANSPORT=' . $transport);
        $client = new Client(socketPath: $this->socketPath, timeoutMs: 5000);

        try {
            $this->assertSame($transport, $client->transport());

            $this->assertNull($client->get('phpdemo.greeting'));

            $client->put('phpdemo.greeting', 'hello php');
            $this->assertSame('hello php', $client->get('phpdemo.greeting'));

            $client->put('phpdemo.nested', ['a' => 1, 'b' => true]);
            $this->assertSame(['a' => 1, 'b' => true], $client->get('phpdemo.nested'));

            $this->assertSame('hello php!', $client->eval('{{ phpdemo.greeting }}!'));

            $rows = $client->status();
            $this->assertNotEmpty($rows);
            $this->assertContainsOnlyInstancesOf(CacheRow::class, $rows);

            $client->put('phpdemo.greeting', null);
            $this->assertNull($client->get('phpdemo.greeting'));
        } finally {
            $client->close();
        }
    }

    #[DataProvider('transportProvider')]
    public function testSessionContextAndIo(string $transport): void
    {
        putenv('BEACHCOMBER_PHP_TRANSPORT=' . $transport);
        $client = new Client(socketPath: $this->socketPath, timeoutMs: 5000);
        $session = $client->session();

        try {
            $dir = $this->tmpDir . '/proj';
            mkdir($dir, 0755, true);
            $session->setContext($dir);

            $session->put('phpsess.name', 'scoped');
            $this->assertSame('scoped', $session->get('phpsess.name'));
            $this->assertNull($client->get('phpsess.name')); // global entry has no value

            $ioResult = $session->io('phpio.in', 'phpio.in', ['val' => 42]);
            $this->assertSame(['val' => 42], $ioResult);
        } finally {
            $session->close();
            $client->close();
        }
    }

    #[DataProvider('transportProvider')]
    public function testWatchStream(string $transport): void
    {
        putenv('BEACHCOMBER_PHP_TRANSPORT=' . $transport);
        $client = new Client(socketPath: $this->socketPath, timeoutMs: 5000);

        try {
            $client->put('phpwatch.v', 'one');
            $stream = $client->watch('phpwatch.v');
            try {
                $first = $stream->nextEvent(2000);
                $this->assertInstanceOf(WatchEvent::class, $first);
                $this->assertSame('one', $first->data);

                $client->put('phpwatch.v', 'two');
                $second = $stream->nextEvent(2000);
                $this->assertInstanceOf(WatchEvent::class, $second);
                $this->assertSame('two', $second->data);

                try {
                    $stream->nextEvent(50);
                    $this->fail('Expected TimeoutError when no new watch event arrives');
                } catch (TimeoutError $e) {
                    $this->assertSame('timeout', $e->kind);
                }

                $stream->cancel();
                $this->assertNull($stream->nextEvent(100));
            } finally {
                $stream->close();
            }
        } finally {
            $client->close();
        }
    }

    public function testFfiHelloAndIntrospect(): void
    {
        putenv('BEACHCOMBER_PHP_TRANSPORT=ffi');
        $client = new Client(socketPath: $this->socketPath, timeoutMs: 5000);

        try {
            $hello = $client->hello();
            $this->assertInstanceOf(HelloInfo::class, $hello);
            $this->assertNotSame('', $hello->protocolVersion);
            $this->assertNotSame('', $hello->daemonVersion);

            $introspect = $client->introspect('daemon');
            $this->assertInstanceOf(IntrospectResponse::class, $introspect);
            $this->assertSame('daemon', $introspect->subject);
            $this->assertInstanceOf(DaemonHealth::class, $introspect->daemon);
            $this->assertGreaterThan(0, $introspect->daemon->pid);
        } finally {
            $client->close();
        }
    }

    public function testFfiClosedClientRaisesIoError(): void
    {
        putenv('BEACHCOMBER_PHP_TRANSPORT=ffi');
        $client = new Client(socketPath: $this->socketPath, timeoutMs: 5000);
        $client->close();
        $client->close();

        $this->expectException(IoError::class);
        $this->expectExceptionMessage('the client is closed');
        $client->hello();
    }

    public function testFfiMissingLibraryFailsLoudly(): void
    {
        putenv('BEACHCOMBER_PHP_TRANSPORT=ffi');
        putenv('BEACHCOMBER_LIB=/nonexistent/path/libbeachcomber.so');

        try {
            $this->expectException(LibraryNotFoundError::class);
            new Client(socketPath: $this->socketPath);
        } finally {
            putenv('BEACHCOMBER_LIB=' . $this->libPath);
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
                @unlink($path);
            } elseif (is_dir($path)) {
                self::rmrf($path);
            }
        }
        @rmdir($dir);
    }
}
