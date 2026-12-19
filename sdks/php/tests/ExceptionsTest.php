<?php

declare(strict_types=1);

namespace Beachcomber\Tests;

use Beachcomber\Envelope;
use Beachcomber\Exception\CombError;
use Beachcomber\Exception\ParseError;
use Beachcomber\Exception\TimeoutError;
use PHPUnit\Framework\TestCase;

final class ExceptionsTest extends TestCase
{
    public function testUnknownKindYieldsBaseCombError(): void
    {
        $err = CombError::fromEnvelope('future_kind', 'something new', '1.0.0');
        $this->assertSame(CombError::class, $err::class);
        $this->assertSame('future_kind', $err->kind);
        $this->assertSame('something new', $err->getMessage());
        $this->assertSame('1.0.0', $err->libraryVersion);
    }

    public function testEnvelopeUnwrapOk(): void
    {
        $data = Envelope::decodeAndUnwrap('{"ok":true,"data":{"branch":"main"}}', '0.13.0');
        $this->assertSame(['branch' => 'main'], $data);
    }

    public function testEnvelopeUnwrapError(): void
    {
        $this->expectException(TimeoutError::class);
        $this->expectExceptionMessage('timed out');
        Envelope::decodeAndUnwrap('{"ok":false,"error":{"kind":"timeout","message":"timed out"}}', '0.13.0');
    }

    public function testMalformedEnvelopeThrowsParseError(): void
    {
        $this->expectException(ParseError::class);
        Envelope::decodeAndUnwrap('not json', '0.13.0');
    }
}
