'use strict'

const assert = require('node:assert/strict')
const { readFile } = require('node:fs/promises')
const { join } = require('node:path')
const { createServer } = require('node:http')
const { once } = require('node:events')

/** Permission policy page: location requests can only be refused, and notifications cannot be displayed. */
const sitePermissionPolicyFixture = `<!doctype html><title>CEF permission policy</title>
  <button id="location">Request refused location</button>
  <button id="notifications">Request policy notifications</button>
  <p id="settings">Waiting for permission state</p>
  <p id="locationResult"></p><p id="notificationResult"></p><p id="delivery">No delivery attempts</p>
  <script>
    const NativeNotification = Notification;
    window.Notification = new Proxy(NativeNotification, {
      construct() { delivery.textContent='Forbidden notification construction'; throw Error('Notification delivery is disabled'); },
      get(target,key) { return key==='requestPermission' ? target.requestPermission.bind(target) : Reflect.get(target,key,target); }
    });
    Promise.all(['geolocation','notifications'].map(name => navigator.permissions.query({name}))).then(status => {
      const publish=()=>settings.textContent='Site settings '+status.map(permission=>permission.state).join(' ');
      for(const permission of status) permission.onchange=publish;
      publish();
    });
    document.getElementById('location').onclick=async()=>{
      const permission=await navigator.permissions.query({name:'geolocation'});
      if(permission.state!=='prompt') throw Error('This fixture never acquires an allowed position');
      navigator.geolocation.getCurrentPosition(()=>locationResult.textContent='Forbidden position received',
        error=>locationResult.textContent='Location refused '+error.code,{timeout:3000,maximumAge:0});
    };
    document.getElementById('notifications').onclick=async()=>{
      const decision=await Notification.requestPermission();
      notificationResult.textContent='Notification permission '+decision;
    };
  </script>`

/** Drives real Host persistence and mediation without requesting an allowed position or creating a notification. */
async function verifySitePermissionPolicy({ launch, permissions, browserPanel, fixture, profile, waitFor, readUntil, restore }) {
  const origin = new URL(fixture).origin
  const expected = { access: 'default', media: 'default', geolocation: 'block', notifications: 'allow' }
  const path = join(profile, 'cef-hydra-profile.json')
  const stored = async () => JSON.parse(await readFile(path, 'utf8')).sites
  const child = await launch()
  const operations = []
  try {
    const tabId = await child.call('lab_claim_tab', {})
    const show = async text => {
      const state = await readUntil(child, value => value.content?.includes(text), 8_000)
      assert.ok(state.content?.includes(text), `Missing ${text}: ${state.content}`)
      assert.ok(!state.content?.includes('Forbidden '), 'The fixture attempted OS delivery')
      assert.equal(state.tabId, tabId, 'The permission task changed its assigned tab')
      operations.push({ text, url: state.url, tabId: state.tabId })
    }
    const request = async (kind, label, choice, requestedOrigin = origin) => {
      const click = child.call('click_element', { name: label })
      void click.catch(() => {})
      const pending = await waitFor(() => permissions.shift(), `Missing ${kind} approval`)
      assert.deepEqual(pending.request, { kind, origin: requestedOrigin, scope: 'site' })
      pending.decide.resolve(choice)
      assert.equal((await click).success, true)
    }
    if (restore) {
      await show('Site settings denied granted')
      assert.deepEqual((await stored())[origin], expected)
      assert.deepEqual(await browserPanel('sites'), [{ origin, ...expected }])
      assert.equal(permissions.length, 0, 'Restored decisions requested another approval')
      return { tabId, title: 'CEF permission policy', sitePermissionPolicy: { phase: 'restore', origin, profile: path, operations, persisted: expected } }
    }
    await show('Site settings prompt prompt')
    await request('geolocation', 'Request refused location', 'block')
    await show('Location refused 1')
    await show('Site settings denied prompt')
    assert.equal((await stored())[origin].geolocation, 'block')
    await browserPanel('set-site', { origin, access: 'default', media: 'default', geolocation: 'allow' })
    await show('Site settings granted prompt')
    await request('notifications', 'Request policy notifications', 'always')
    await show('Notification permission granted')
    await show('Site settings granted granted')
    assert.deepEqual((await stored())[origin], { access: 'default', media: 'default', geolocation: 'allow', notifications: 'allow' })
    const other = createServer((_request, response) => response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(sitePermissionPolicyFixture))
    let otherOrigin
    try {
      other.listen(0, '127.0.0.1')
      await once(other, 'listening')
      otherOrigin = `http://127.0.0.1:${other.address().port}`
      assert.equal((await child.call('navigate', { url: otherOrigin, navigationApproved: true })).success, true)
      await show('Site settings prompt prompt')
      assert.equal((await stored())[otherOrigin], undefined)
      await request('notifications', 'Request policy notifications', undefined, otherOrigin)
      await show('Notification permission default')
      assert.equal((await stored())[otherOrigin], undefined)
      assert.equal((await child.call('navigate', { url: fixture, navigationApproved: true })).success, true)
      await show('Site settings granted granted')
    } finally {
      await new Promise(resolve => { other.close(resolve); other.closeAllConnections() })
    }
    await browserPanel('set-site', { origin, access: 'default', media: 'default', geolocation: 'block', notifications: 'block' })
    await show('Site settings denied denied')
    assert.equal((await stored())[origin].notifications, 'block')
    await browserPanel('remove-site', { origin })
    await show('Site settings prompt prompt')
    assert.equal((await stored())[origin], undefined)
    const pending = child.call('click_element', { name: 'Request policy notifications' })
    void pending.catch(() => {})
    const question = await waitFor(() => permissions.shift(), 'Missing notification question before takeover')
    assert.deepEqual(question.request, { kind: 'notifications', origin, scope: 'site' })
    await browserPanel('lab-stop')
    await waitFor(() => question.signal.aborted, 'Takeover did not cancel the pending approval')
    question.decide.resolve('always')
    await child.close()
    assert.equal((await browserPanel('lab-status')).running, false)
    assert.equal((await browserPanel('lab-tabs')).activeTabId, tabId)
    assert.deepEqual(await browserPanel('sites'), [])
    assert.deepEqual(await stored(), {})
    await browserPanel('set-site', { origin, ...expected })
    assert.deepEqual((await stored())[origin], expected)
    return { tabId, title: 'CEF permission policy', sitePermissionPolicy: { phase: 'write', origin, profile: path, operations,
      persisted: expected, takeoverCancelled: true, lateGrantIgnored: true, sameTab: true, isolatedOrigin: otherOrigin } }
  } finally { await child.close() }
}

module.exports = { sitePermissionPolicyFixture, verifySitePermissionPolicy }
