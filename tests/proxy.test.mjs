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

const withUpstream = async (t, handler) => {
  const upstream = createServer(handler)
  await new Promise((resolve) => upstream.listen(0, '127.0.0.1', resolve))
  t.after(() => { upstream.closeAllConnections(); upstream.close() })
  return `http://127.0.0.1:${upstream.address().port}`
}

test('批量统计区分 HTTP 响应和请求失败，仍提供最后一个 HTTP 响应', async (t) => {
  const statuses = [200, 304, 404, 503]
  let i = 0
  const url = await withUpstream(t, (req, res) => {
    if (i === statuses.length) return req.socket.destroy()
    res.writeHead(statuses[i++], { 'content-type': 'text/plain' }); res.end('test')
  })
  const batch = await (await call('/api/batch', { times: 5, concurrency: 1, url })).json()
  assert.deepEqual(batch.statusClasses, { '2xx': 1, '3xx': 1, '4xx': 1, '5xx': 1, other: 0 })
  assert.equal(batch.fail, 1)
  assert.equal(batch.last.status, 503)
})

test('二进制响应可以按字节还原，不返回占位文本作为下载内容', async (t) => {
  const bytes = Buffer.from([0, 1, 127, 128, 255])
  const url = await withUpstream(t, (_, res) => {
    res.writeHead(200, { 'content-type': 'application/octet-stream; name=example.txt' }); res.end(bytes)
  })
  const result = await (await call('/api/send', { url })).json()
  assert.equal(result.bodyEncoding, 'base64')
  assert.deepEqual(Buffer.from(result.bodyBase64, 'base64'), bytes)
})


test('超出下载上限的二进制只返回大小和摘要', async (t) => {
  const bytes = Buffer.alloc(8 * 1024 * 1024 + 1)
  const url = await withUpstream(t, (_, res) => {
    res.writeHead(200, { 'content-type': 'application/octet-stream' }); res.end(bytes)
  })
  const result = await (await call('/api/send', { url })).json()
  assert.equal(result.bodyEncoding, 'unavailable')
  assert.equal(result.bodyBase64, undefined)
  assert.equal(result.size, bytes.length)
})
