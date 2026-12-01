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
    if (!elements.has(id)) elements.set(id, { value: ({ '#url': 'http://localhost:8080/echo', '#method': method, '#timeout': '30' })[id] || '', innerHTML: '', children: [], classList: { toggle() {} }, addEventListener() {}, querySelectorAll: () => [] })
    return elements.get(id)
  }
  const notices = []
  const context = vm.createContext({
    document: { querySelector: el, querySelectorAll: () => [], addEventListener() {}, documentElement: { dataset: {} }, createElement: () => ({ remove() {} }) },
    localStorage: { getItem() {} }, matchMedia: () => ({ addEventListener() {} }),
    URLSearchParams, AbortController,
    fetch, setTimeout(fn) { const id = Symbol(); timers.set(id, fn); return id }, clearTimeout: (id) => timers.delete(id),
  })
  el('#toasts').append = (node) => notices.push(node.textContent)
  const evalInPage = (code) => vm.runInContext(code, context)
  evalInPage(script.slice(0, script.indexOf('/* ---------------- 启动')))
  return { evalInPage, notices, flush: async () => { const jobs = [...timers.values()]; timers.clear(); await Promise.all(jobs.map((fn) => fn())) } }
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
