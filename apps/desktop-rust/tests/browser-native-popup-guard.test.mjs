import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import test from 'node:test'

const read = file => readFile(new URL('../src/' + file, import.meta.url), 'utf8')

test('Agent popup registration retains the default engine deny and the personal handler', async () => {
  const [popup, platform, personal] = await Promise.all([
    read('browser_platform_popup.rs'), read('browser_platform.rs'), read('browser_platform_page_menu.rs'),
  ])
  assert.match(platform, /with_new_window_req_handler\(\|_, _\| NewWindowResponse::Deny\)/u)
  assert.match(popup, /let Some\(session\) = page\.agent_session\.clone\(\) else \{ return Ok\(\(\)\); \}/u)
  const callback = popup.slice(popup.indexOf('core.add_NewWindowRequested('), popup.indexOf('\nfn remove('))
  assert.ok(callback.indexOf('args.SetHandled(true)') < callback.indexOf('args.IsUserInitiated('))
  assert.match(popup, /OriginalSourceFrameInfo\(\)\.ok\(\)\?/u)
  assert.match(popup, /main_frame != source_frame/u)
  assert.match(callback, /frame_address != permit\.source\.url/u)
  assert.match(callback, /same_origin\.then_some\(destination\)/u)
  assert.doesNotMatch(callback, /with_tabs\(|load_url\(|\.add_page\(/u)
  assert.match(personal, /core\.add_NewWindowRequested\(/u)
  assert.match(personal, /tabs\.add\(owner, browser, Some\(url\), None\)/u)
})

test('Popup creation preserves assignment and uses the same isolated session for both actors', async () => {
  const [popup, platform] = await Promise.all([read('browser_platform_popup.rs'), read('browser_platform.rs')])
  const open = popup.slice(popup.indexOf('\nfn open('), popup.indexOf('\npub(super) fn drain_agent('))
  assert.match(open, /tabs\.add_page\(window, browser, None, Some\(&ticket\.session\), false, manual\)/u)
  assert.match(platform, /with_incognito\(agent \|\| browser\.fixture\.is_some\(\)\)/u)
  assert.match(platform, /signals\.paused\.set\(_paused\)/u)
  assert.match(platform, /if select \{ self\.active = Some\(id\); \}/u)
  assert.match(open, /if manual \{ tabs\.active = Some\(child\); \}/u)
  assert.doesNotMatch(popup, /agent_tabs\.insert|agent_tabs\.remove/u)
  assert.doesNotMatch(open, /Some\(destination\), None|Some\(url\), None/u)
})

test('Native input scopes and consumption retain document, authority and takeover checks', async () => {
  const [popup, click, agent, control] = await Promise.all([
    read('browser_platform_popup.rs'), read('browser_agent_click.rs'),
    read('browser_platform_agent.rs'), read('browser_desktop_control.rs'),
  ])
  const pressed = click.indexOf('"type":"mousePressed"')
  assert.ok(click.indexOf('popup::input(page);') < pressed)
  assert.match(agent, /if method == "press" \{\s+let value = input::with_focus_emulation[\s\S]*?let _popup_input = super::popup::input\(page\);\s+input::press\(/u)
  assert.match(popup, /fn input\(page: &Page\) -> Option<Input>/u)
  assert.match(popup, /source\(page\)\.ok\(\)\?/u)
  assert.match(popup, /self\.signals\.popup\.borrow_mut\(\)\.input = None/u)
  assert.match(popup, /page\.signals\.document\.get\(\) == ticket\.document/u)
  assert.match(popup, /page\.signals\.control_revision\.get\(\) == ticket\.revision/u)
  assert.match(popup, /!signals\.paused\.get\(\) \|\| inflight::blocks_native_menu\(&signals, true\)/u)
  assert.match(popup, /permit\.guard\.check\(\)\.is_err\(\)/u)
  assert.match(control, /super::popup::drain_agent\(tabs, window, browser, session, target, status\)/u)
  assert.doesNotMatch(popup, /inflight::defer\(/u)
  assert.ok(popup.indexOf('guard.check()?;', popup.indexOf('page.view.set_bounds(')) < popup.indexOf('page.view.load_url('))
})

test('The second popup fixture origin retains canonical loopback and Host checks', async () => {
  const platform = await read('browser_platform.rs')
  const scope = platform.slice(platform.indexOf('let history_fixture='), platform.indexOf('app.add_capability('))
  assert.match(scope, /fixture_scope::secondary_origin\(smoke,/u)
  assert.match(scope, /HYDRA_DESKTOP_BROWSER_COOKIE_PHASE/u)
  assert.match(scope, /HYDRA_DESKTOP_BROWSER_POPUP_FIXTURE/u)
  assert.match(scope, /url\.scheme\(\)!="http" \|\| url\.host_str\(\)!=Some\("127\.0\.0\.1"\) \|\| url\.path\(\)!="\/"/u)
  assert.match(scope, /url\.query\(\)\.is_some\(\) \|\| url\.fragment\(\)\.is_some\(\)/u)
  assert.match(scope, /!external_destination_allowed\(&url,host\)/u)
  assert.match(scope, /fixture\.origin\(\)==url\.origin\(\)/u)
})
