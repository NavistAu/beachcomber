import './helpers.js'; // side effect: defaults COMB_BIN/BEACHCOMBER_LIB to local builds when present
import { describe, it, before, after } from 'node:test';
import assert from 'node:assert/strict';
import { daemonAvailable, spawnDaemon, type TestDaemon } from './helpers.js';
import { unwrap } from '../src/envelope.js';
import { ParseError } from '../src/errors.js';
import { createSubprocessTransport } from '../src/subprocess_transport.js';
import type { ClientHandle, Transport, IoCallOptions } from '../src/transport.js';

const skip = !daemonAvailable();
const none: IoCallOptions = { force: false, wait: undefined, ttl: undefined, persist: false };

// The subprocess tier's `io` is one `comb io -f json <put key> <get key>`
// with the input on stdin.
describe('subprocess transport io against a real daemon', { skip }, () => {
  let daemon: TestDaemon;
  let tp: Transport;
  let handle: ClientHandle;
  const savedEnv: Record<string, string | undefined> = {};

  before(async () => {
    daemon = await spawnDaemon();
    // The spawned `comb` reads config under $HOME/$XDG_*, so it gets the daemon's dirs.
    for (const name of ['HOME', 'XDG_CONFIG_HOME', 'XDG_STATE_HOME']) savedEnv[name] = process.env[name];
    process.env['HOME'] = daemon.tmpDir;
    process.env['XDG_CONFIG_HOME'] = daemon.tmpDir;
    process.env['XDG_STATE_HOME'] = daemon.tmpDir + '/.local/state';
    tp = createSubprocessTransport();
    handle = tp.newClient({ socketPath: daemon.sockPath, timeoutMs: 5000 });
    unwrap(await tp.put(handle, 'iov:template', JSON.stringify({ n: '{{ input.n }}', stored: '{{ comb.sess.s1p.n }}' }), undefined, undefined, false));
  });

  after(() => {
    tp.freeClient(handle);
    daemon.stop();
    for (const [name, value] of Object.entries(savedEnv)) {
      if (value === undefined) delete process.env[name];
      else process.env[name] = value;
    }
  });

  it('puts the input and reads with it bound', async () => {
    const input = JSON.stringify({ session_id: 's1', n: 5 });
    assert.equal(unwrap(await tp.io(handle, 'sess.{session_id}', 'iov.n', input, undefined, undefined, none)), 5);
    const again = JSON.stringify({ session_id: 's1p', n: 6 });
    const withPut = { ...none, ttl: '1h', persist: true };
    assert.equal(unwrap(await tp.io(handle, 'sess.{session_id}', 'iov.stored', again, undefined, undefined, withPut)), 6);
  });

  it('a placeholder the input lacks is a parse_error', async () => {
    const r = await tp.io(handle, 'sess.{session_id}', 'iov.n', '{"n":1}', undefined, undefined, none);
    assert.throws(() => unwrap(r), ParseError);
  });

  it('input that is not a JSON object stores nothing and the read goes on', async () => {
    assert.equal(unwrap(await tp.io(handle, 'sess.x', 'iov.n', 'nope', undefined, undefined, none)), null);
  });
});
