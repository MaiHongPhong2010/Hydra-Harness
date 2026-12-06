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
  assert.doesNotMatch(agent, /Action::DeveloperTools|OpenDevToolsWindow/u)
  const personal = install.slice(install.indexOf('let host ='))
  assert.match(personal, /add_NewWindowRequested\(/u)
  assert.match(personal, /add_ContextMenuRequested\(/u)
  assert.doesNotMatch(personal, /blocks_native_menu\(/u)
  assert.match(personal, /w!\("Developer tools"\), Action::DeveloperTools/u)
})

test('Personal Developer tools retain selected-document guards and enable native Inspect on Windows personal pages', async () => {
  const [menu, platform] = await Promise.all([
    readFile(new URL('../src/browser_platform_page_menu.rs', import.meta.url), 'utf8'),
    readFile(new URL('../src/browser_platform.rs', import.meta.url), 'utf8'),
  ])
  const open = menu.slice(menu.indexOf('pub(super) fn developer_tools('), menu.indexOf('#[derive(Clone, Copy'))
  assert.match(open, /Action::DeveloperTools\.allowed\(true, page\.agent_session\.is_none\(\)\)/u)
  assert.ok(open.indexOf('return Err(') < open.indexOf('OpenDevToolsWindow()'))
  const drain = menu.slice(menu.indexOf('pub(super) fn drain('))
  assert.match(drain.slice(0, drain.indexOf('match command.action')), /selected_personal_page\(tabs, owner, tab, command\.document\)/u)
  const guard = menu.slice(menu.indexOf('fn selected_personal_page'), menu.indexOf('fn show_pdf_error'))
  assert.match(guard, /tabs\.active != Some\(tab\)/u)
  assert.match(guard, /page\.agent_session\.is_none\(\) && page\.signals\.document\.get\(\) == document/u)
  assert.match(platform, /\.with_devtools\(cfg!\(windows\) && !agent\)/u)
  assert.match(platform, /action\.allowed\(manual, page\.agent_session\.is_none\(\)\)/u)
  assert.match(platform, /Action::DeveloperTools => \{\s+page_menu::developer_tools\(page\)/u)
})
