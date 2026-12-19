<?php

declare(strict_types=1);

namespace Beachcomber\Tests;

use Beachcomber\Transport\SubprocessTransport;
use PHPUnit\Framework\TestCase;

final class SubprocessTransportTest extends TestCase
{
    public function testProtocolRefusalClassification(): void
    {
        $stderr = "error: the daemon speaks protocol 99, which cannot talk to this client (2)\n";
        $env = SubprocessTransport::protocolRefusal($stderr);
        $this->assertNotNull($env);
        $this->assertFalse($env['ok']);
        $this->assertSame('protocol_mismatch', $env['error']['kind']);
    }

    public function testWaitRefusalClassification(): void
    {
        $stderr = "error: invalid value 'bogus' for '--wait <DURATION|forever>': invalid duration\n";
        $env = SubprocessTransport::getEnvelope('git.branch', 2, '', $stderr);
        $this->assertFalse($env['ok']);
        $this->assertSame('parse_error', $env['error']['kind']);
        $this->assertSame('invalid duration', $env['error']['message']);
    }

    public function testKeyErrorClassification(): void
    {
        $stderr = "error: foo.bar: unknown provider\n";
        $env = SubprocessTransport::getEnvelope('foo.bar', 2, '', $stderr);
        $this->assertFalse($env['ok']);
        $this->assertSame('server_error', $env['error']['kind']);
        $this->assertSame('unknown provider', $env['error']['message']);
    }

    public function testDaemonNotRunningClassification(): void
    {
        $stderr = "error: daemon: Connection refused (os error 61)\n";
        $env = SubprocessTransport::envelopeFromFailure($stderr);
        $this->assertFalse($env['ok']);
        $this->assertSame('daemon_not_running', $env['error']['kind']);
    }
}
