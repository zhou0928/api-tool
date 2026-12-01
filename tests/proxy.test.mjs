import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { copyFile, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'

const dir = await mkdtemp(join(tmpdir(), 'api-tool-test-'))
for (const file of ['server.mjs', 'index.html']) await copyFile(new URL(`../${file}`, import.meta.url), join(dir, file))
const child = spawn(process.execPath, ['server.mjs'], { cwd: dir, env: { ...process.env, PORT: '0' } })
const [startup] = await once(child.stdout, 'data')
const base = startup.toString().match(/http:\/\/127\.0\.0\.1:\d+/)[0]
const call = (path, body) => fetch(base + path, { ...(body && { method: 'POST', body: JSON.stringify(body), headers: { 'content-type': 'application/json' } }), signal: AbortSignal.timeout(3000) })
test.after(async () => { child.kill(); await once(child, 'exit'); await rm(dir, { recursive: true, force: true }) })

test('本地页面可用，未知路径返回 404', async () => {
  assert.equal((await call('/')).status, 200)
  assert.equal((await call('/missing-page')).status, 404)
})

test('损坏的状态文件不被当成空数据，保存失败有明确状态', async () => {
  const data = join(dir, 'data.json')
  await writeFile(data, '{')
  try {
    assert.equal((await call('/api/state')).status, 500)
    assert.equal((await call('/api/state', { env: { test: 'value' } })).status, 500)
    assert.equal(await readFile(data, 'utf8'), '{')
  } finally { await rm(data) }
})

test('多个保存请求都能完成，且只留下完整快照', async () => {
  const saves = await Promise.all(Array.from({ length: 8 }, (_, i) => call('/api/state', { env: { n: i } })))
  assert.ok(saves.every((res) => res.ok))
  const saved = await (await call('/api/state')).json()
  assert.ok(Number.isInteger(saved.env.n))
})

test('收到响应头后仍可取消慢响应体', async (t) => {
  const upstream = createServer((_, res) => {
    res.writeHead(200, { 'content-type': 'text/plain' }); res.write('start')
  })
  await new Promise((resolve) => upstream.listen(0, '127.0.0.1', resolve))
  t.after(() => { upstream.closeAllConnections(); upstream.close() })
  const received = once(upstream, 'request')
  const sending = call('/api/send', { id: 'slow-body', timeout: 0.5, url: `http://127.0.0.1:${upstream.address().port}` }).then((r) => r.json())
  await received
  await new Promise((r) => setTimeout(r, 100))
  assert.ok((await call('/api/abort', { id: 'slow-body' })).ok)
  assert.equal((await sending).error, '已取消')
})
