import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { test } from 'node:test'

test('Agent network subscription precedes load and owned reads expose no body command', async () => {
  const source = await readFile(new URL('../src/browser_platform.rs', import.meta.url), 'utf8')
  const add = source.slice(source.indexOf('let agent_network = if agent'))
  assert.ok(add.indexOf('attach_agent_network(') < add.indexOf('view.load_url('))
  const page = source.slice(source.indexOf('struct Page {'), source.indexOf('impl Drop for Page'))
  assert.ok(page.indexOf('agent_network:') < page.indexOf('view: WebView'))
  const native = await readFile(new URL('../src/browser_agent_network.rs', import.meta.url), 'utf8')
  assert.match(native, /authority\.check\(\)/u)
  assert.match(native, /control_revision\.get\(\) != revision/u)
  assert.match(native, /remove_DevToolsProtocolEventReceived/u)
  assert.match(native, /state\.borrow\(\)\.epoch != epoch/u)
  assert.doesNotMatch(native, /Network\.getResponseBody|Network\.getRequestPostData|Runtime\.evaluate/u)
  assert.match(native, /bind_connection\(connection\)/u)
  assert.match(native, /read_fixture::wait\(page, browser, &core, &tree\)\?;\s*check\(\)\?/u)
  const fixture = await readFile(new URL('../src/browser_network_read_fixture.rs', import.meta.url), 'utf8')
  assert.match(fixture, /HYDRA_DESKTOP_BROWSER_NETWORK_LIFECYCLE/u)
  assert.match(fixture, /browser\s*\.fixture\s*\.as_ref\(\)/u)
  assert.match(fixture, /current\.origin\(\) != fixture\.origin\(\)/u)
  assert.match(fixture, /COOKIE_PHASE.*agent-network/u)
  assert.doesNotMatch(fixture, /args\[|Network\.getResponseBody|Network\.getRequestPostData/u)
})
