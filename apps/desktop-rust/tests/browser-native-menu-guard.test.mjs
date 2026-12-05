import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { test } from 'node:test'

test('Agent menu suppression registers before personal-only menu and popup handlers', async () => {
  const source = await readFile(new URL('../src/browser_platform_page_menu.rs', import.meta.url), 'utf8')
  const install = source.slice(source.indexOf('pub(super) fn install('))
  const agent = install.slice(install.indexOf('if page.agent_session.is_some()'), install.indexOf('let host ='))
  assert.match(install.slice(0, install.indexOf('if page.agent_session.is_some()')), /CoreWebView2\(\)/u)
  assert.match(agent, /add_ContextMenuRequested\(/u)
  assert.match(agent, /blocks_native_menu\(&signals, true\)/u)
  assert.match(agent, /args\.SetHandled\(true\)/u)
  assert.ok(agent.indexOf('add_ContextMenuRequested(') < agent.lastIndexOf('return Ok(());'))
  assert.doesNotMatch(agent, /with_tabs\(|add_NewWindowRequested\(/u)
  const personal = install.slice(install.indexOf('let host ='))
  assert.match(personal, /add_NewWindowRequested\(/u)
  assert.match(personal, /add_ContextMenuRequested\(/u)
  assert.doesNotMatch(personal, /blocks_native_menu\(/u)
})
