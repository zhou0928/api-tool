import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'
import vm from 'node:vm'

const html = readFileSync(new URL('../index.html', import.meta.url), 'utf8')
const script = html.match(/<script>([\s\S]*?)<\/script>/)[1]
const harness = (fetch, method = 'GET') => {
  const timers = new Map()
  const elements = new Map()
  const el = (id) => {
    if (!elements.has(id)) elements.set(id, { value: ({ '#url': 'http://localhost:8080/echo', '#method': method, '#timeout': '30' })[id] || '', innerHTML: '', style: {}, children: [], classList: { toggle() {} }, addEventListener() {}, querySelectorAll: () => [] })
    return elements.get(id)
  }
  const notices = [], downloads = []
  const context = vm.createContext({
    document: { querySelector: el, querySelectorAll: () => [], addEventListener() {}, documentElement: { dataset: {} }, createElement: () => ({ remove() {}, click() {} }) },
    localStorage: { getItem() {} }, matchMedia: () => ({ addEventListener() {} }),
    URLSearchParams, AbortController, Blob, atob,
    URL: class extends URL { static createObjectURL(blob) { downloads.push(blob); return 'blob:fixture' } static revokeObjectURL() {} },
    fetch, setTimeout(fn) { const id = Symbol(); timers.set(id, fn); return id }, clearTimeout: (id) => timers.delete(id),
  })
  el('#toasts').append = (node) => notices.push(node.textContent)
  const evalInPage = (code) => vm.runInContext(code, context)
  evalInPage(script.slice(0, script.indexOf('/* ---------------- 启动')))
  return { evalInPage, notices, downloads, flush: async () => { const jobs = [...timers.values()]; timers.clear(); await Promise.all(jobs.map((fn) => fn())) } }
}

const response = (data, ok = true) => ({ ok, json: async () => data })

test('保存回包不替换环境变量或回滚新编辑', async () => {
  let reply
  const snapshots = []
  const page = harness(async (_, { body }) => {
    snapshots.push(JSON.parse(body))
    if (snapshots.length === 1) return new Promise((resolve) => { reply = resolve })
    return response(snapshots.at(-1))
  })
  page.evalInPage(`state.envs = { dev: { name: 'first' } }; state.envActive = 'dev'; state.env = state.envs.dev;
    canPersist = true; persist()`)
  const saving = page.flush()
  await Promise.resolve()
  page.evalInPage(`state.env.name = 'second'; persist()`)
  reply(response(snapshots[0]))
  await saving
  await page.flush()
  assert.equal(snapshots.at(-1).envs.dev.name, 'second')
})

test('发送接口收到以秒为单位的超时', async () => {
  let payload
  const page = harness(async (_, { body }) => {
    payload = JSON.parse(body)
    return response({ error: 'fixture' })
  })
  await page.evalInPage('send()')
  assert.equal(payload.timeout, 30)
})

test('保存失败会提示，而且下一次仍可保存', async () => {
  let calls = 0
  const page = harness(async () => response({}, ++calls === 2))
  page.evalInPage(`canPersist = true; persist()`)
  await page.flush()
  assert.ok(page.notices.some((msg) => msg.includes('保存失败')))
  page.evalInPage('persist()')
  await page.flush()
  assert.equal(calls, 2)
})

test('支持的 Postman 请求规范化后可导入', () => {
  const page = harness(async () => response({}))
  assert.equal(page.evalInPage(`normalizeImport(fromPostman({ item: [{ name: 'Sample', request: { method: 'get', url: 'https://example.com/' } }] }))[0].requests[0].method`), 'GET')
})

test('不支持的 HTTP 方法明确报错，而不是导入为一个无法选择的方法', () => {
  const page = harness(async () => response({}))
  assert.throws(() => page.evalInPage(`normalizeImport([{ name: 'Sample', requests: [{ method: 'TRACE', url: 'https://example.com/' }] }])`), /请求方法不受支持/)
})

test('Params 保留同名参数、空值和 URL 片段', () => {
  const page = harness(async () => response({}))
  assert.equal(page.evalInPage(`JSON.stringify(parseUrl('https://example.com/?tag=one&tag=two&empty=#top'))`), JSON.stringify({
    base: 'https://example.com/', params: [['tag', 'one'], ['tag', 'two'], ['empty', '']], hash: '#top',
  }))
})

test('下载按钮使用二进制原始字节；超过上限时不可下载', async () => {
  const page = harness(async () => response({}))
  const fixture = `{ status: 200, headers: {}, ms: 1, size: 5, body: '二进制预览', bodyEncoding: 'base64', bodyBase64: 'AAF/gP8=' }`
  page.evalInPage(`finishSingle(${fixture}); $('#dl').onclick()`)
  assert.deepEqual([...new Uint8Array(await page.downloads[0].arrayBuffer())], [0, 1, 127, 128, 255])
  page.evalInPage(`finishSingle({ ...${fixture}, bodyEncoding: 'unavailable' }); $('#dl').onclick()`)
  assert.equal(page.downloads.length, 1)
})

test('整批无响应仍在结果栏显示请求失败数', () => {
  const page = harness(async () => response({}))
  page.evalInPage("finishBatch({ last: null, times: 3, ok: 0, fail: 3, statusClasses: {}, errors: ['连接失败'] })")
  assert.match(page.evalInPage("$('#meta').textContent"), /请求失败 3/)
})

test('截断的桌面响应不会误显示为完整大小或允许下载', () => {
  const page = harness(async () => response({}))
  const fixture = `{ status: 200, headers: {}, ms: 1, size: 8388609, body: '响应超过上限', truncated: true, bodyEncoding: 'unavailable' }`
  page.evalInPage(`finishSingle(${fixture})`)
  assert.match(page.evalInPage("$('#meta').textContent"), /响应超过 8 MiB/)
  assert.match(page.evalInPage("$('#dl').title"), /响应读取已停止/)
  assert.equal(page.evalInPage("$('#dl').disabled"), true)
  page.evalInPage(`finishBatch({ last: ${fixture}, times: 3, ok: 3, truncatedResponses: 2, statusClasses: { '2xx': 3 } })`)
  assert.match(page.evalInPage("$('#meta').textContent"), /超限停止 2/)
})

const exportFixture = `state.envs = { dev: { baseUrl: 'https://fixture.invalid', custom: 'fixture-env' } };
  state.collections = [{ id: 'g', name: 'Sample', requests: [{ id: 'r', method: 'POST',
    name: 'https://user:fixture-user@fixture.invalid/api?tag=fixture-a&tag=fixture-b#fixture-fragment',
    url: 'https://user:fixture-user@fixture.invalid/api?tag=fixture-a&tag=fixture-b#fixture-fragment',
    headers: { Authorization: 'Bearer {{custom}}', 'X-Private-Custom': 'fixture-header' },
    bodyType: 'text', body: 'fixture-body' }] }]`

test('默认分享导出清空请求数据，不改变本地数据', async () => {
  const page = harness(async () => response({}))
  page.evalInPage(`${exportFixture}; $('#expBtn').onclick()`)
  const data = JSON.parse(await page.downloads[0].text())
  const request = data.collections[0].requests[0]
  assert.deepEqual(data.envs, { dev: { baseUrl: '', custom: '' } })
  assert.equal(request.url, 'https://fixture.invalid/api?tag=&tag=')
  assert.equal(request.name, request.url)
  assert.deepEqual(request.headers, { Authorization: 'Bearer {{custom}}', 'X-Private-Custom': '' })
  assert.equal(request.body, '')
  assert.equal(page.evalInPage('state.collections[0].requests[0].body'), 'fixture-body')
  assert.equal(page.evalInPage('state.envs.dev.custom'), 'fixture-env')
})

test('原样导出仍可保留环境变量和原始请求', async () => {
  const page = harness(async () => response({}))
  page.evalInPage(`${exportFixture}; exportCollection(true)`)
  const data = JSON.parse(await page.downloads[0].text())
  assert.equal(data.envs.dev.custom, 'fixture-env')
  assert.equal(data.collections[0].requests[0].body, 'fixture-body')
})
