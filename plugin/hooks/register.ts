import type { EngineInterface, Register } from 'claude-code'

// Writes the engine's settings merge for this session to a file that comb's
// `claude.settings` Source reads (claude-comb spec, section 3). Only a mod can
// see the merge: settings hooks, --settings and managed policy all shape it.

let last = ''
let reading = false // our own $.settings.read() raises settings.read too

async function stateDir($: EngineInterface) {
  const env = await $.process.hookEnv()
  const root = (await $.env.get('CLAUDE_CONFIG_DIR')) || `${await $.env.get('HOME')}/.claude`
  return { dir: `${root}/state/claude-comb`, pid: Number(env.CLAUDE_PID) }
}

// The final merge: a plugin's read passes through every settings hook, so its
// answer is the one the engine runs under, where a hook's next(e) is only what
// the hooks beneath returned.
async function publish($: EngineInterface) {
  if (reading) return
  reading = true
  try {
    const sandbox = (await $.settings.read({ key: 'sandbox' })) as { enabled?: boolean } | undefined
    const { dir, pid } = await stateDir($)
    const body = JSON.stringify({ pid, sandbox: { enabled: sandbox?.enabled === true } })
    if (body === last) return
    last = body
    const sid = await $.session.id()
    const tmp = `${dir}/.${sid}.settings.json.tmp`
    await $.fs.write(tmp, JSON.stringify({ ...JSON.parse(body), written_at: Math.floor((await $.clock.now()) / 1000) }))
    // $.fs has no rename; settings change rarely, so one mv per change is cheap. It keeps readers
    // from ever seeing a half-written file.
    await $.process.run(['mv', '-f', tmp, `${dir}/${sid}.settings.json`])
  } finally {
    reading = false
  }
}

export const register: Register = on => {
  on('session.start', async ($, e, next) => {
    const started = await next(e)
    await publish($)
    return started
  })

  // The engine re-reads its merge whenever a settings file changes, `/sandbox` included.
  on('settings.read', async ($, e, next) => {
    const settings = await next(e)
    if (e.source === undefined && !reading) void publish($).catch(() => {})
    return settings
  })
}
