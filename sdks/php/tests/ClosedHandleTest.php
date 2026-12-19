<?php

declare(strict_types=1);

namespace Beachcomber\Tests;

use Beachcomber\Client;
use Beachcomber\Exception\IoError;
use Beachcomber\Exception\UnsupportedError;
use PHPUnit\Framework\TestCase;

final class ClosedHandleTest extends TestCase
{
    private ?string $prevTransport = null;

    protected function setUp(): void
    {
        $v = getenv('BEACHCOMBER_PHP_TRANSPORT');
        $this->prevTransport = $v === false ? null : $v;
        putenv('BEACHCOMBER_PHP_TRANSPORT=subprocess');
    }

    protected function tearDown(): void
    {
        if ($this->prevTransport === null) {
            putenv('BEACHCOMBER_PHP_TRANSPORT');
        } else {
            putenv('BEACHCOMBER_PHP_TRANSPORT=' . $this->prevTransport);
        }
    }

    public function testClosedClientRaisesIoError(): void
    {
        $client = new Client();
        $this->assertSame('subprocess', $client->transport());
        $client->close();
        $client->close(); // idempotent

        $this->expectException(IoError::class);
        $this->expectExceptionMessage('the client is closed');
        $client->get('hostname.short');
    }

    public function testClosedSessionRaisesIoError(): void
    {
        $client = new Client();
        $session = $client->session();
        $session->close();
        $session->close(); // idempotent

        try {
            $this->expectException(IoError::class);
            $this->expectExceptionMessage('the session is closed');
            $session->get('hostname.short');
        } finally {
            $client->close();
        }
    }

    public function testSubprocessRejectsConnectTimeoutMs(): void
    {
        $this->expectException(UnsupportedError::class);
        new Client(connectTimeoutMs: 100);
    }

    public function testSubprocessRejectsHelloAndIntrospect(): void
    {
        $client = new Client();
        try {
            try {
                $client->hello();
                $this->fail('Expected UnsupportedError for hello()');
            } catch (UnsupportedError $e) {
                $this->assertSame('unsupported', $e->kind);
            }

            try {
                $client->introspect('daemon');
                $this->fail('Expected UnsupportedError for introspect()');
            } catch (UnsupportedError $e) {
                $this->assertSame('unsupported', $e->kind);
            }
        } finally {
            $client->close();
        }
    }
}
