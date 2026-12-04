// Synthetic Desktop endpoint for the real Host's authenticated Browser pipe.
import assert from 'node:assert/strict'

export class BrowserHostDispatcher {
  connections = new Map()
  pending = new Map()
  calls = []
  cancellations = []
  lateReply
  injectPoison = false

  constructor(owners, send) {
    this.owners = owners
    this.send = send
  }

  reply(connection, id, result, error) {
    this.send({ type: 'hydra-browser-line', connectionId: connection.id,
      line: JSON.stringify(error === undefined ? { id, ok: true, result } : { id, ok: false, error }) })
  }

  state(connection, tab, metadataOnly) {
    return { url: tab.url, title: `${connection.label} fixture`, tabId: tab.id, activeTabId: connection.selected,
      settled: true, capturedAt: '2026-12-05T00:00:00.000Z',
      tabs: [...connection.tabs.values()].map(page => ({ id: page.id, url: page.url, title: `${connection.label} fixture`, status: 'complete', active: page.id === connection.selected })),
      header: metadataOnly ? '' : `Owner ${connection.label}; value ${tab.value}`,
      content: metadataOnly ? '' : `[16]<input> Value ${tab.value}\n[17]<button> Pending`, footer: '' }
  }

  receive(message) {
    if (message.type === 'hydra-browser-connect') {
      const owner = this.owners.get(message.settings.ownerSession)
      assert.ok(owner, 'The real Browser service must transmit its owning session')
      assert.equal([...this.connections.values()].some(value => value.owner === message.settings.ownerSession), false)
      const id = owner.label === 'ALPHA' ? 11 : 21
      const tab = { id, url: '', value: '' }
      this.connections.set(message.connectionId, { id: message.connectionId, owner: message.settings.ownerSession,
        label: owner.label, window: owner.window, bound: message.settings.ownerSession, selected: id, tabs: new Map([[id, tab]]) })
      this.send({ type: 'hydra-browser-line', connectionId: message.connectionId, line: JSON.stringify({ event: 'ready' }) })
      return
    }
    if (message.type === 'hydra-browser-disconnect') return
    assert.equal(message.type, 'hydra-browser-line')
    const connection = this.connections.get(message.connectionId)
    assert.ok(connection, 'A request must use its established private connection')
    const request = JSON.parse(message.line)
    assert.ok(this.calls.length < 256, 'Bound the scripted dispatcher traffic')
    this.calls.push({ label: connection.label, connection: connection.id, ...request })
    if (request.method === 'cancel_browser_call') {
      this.cancellations.push({ label: connection.label, connection: connection.id, id: request.args.id })
      const pending = this.pending.get(connection.label)
      if (pending && pending.request.id === request.args.id) {
        this.lateReply = pending
        this.pending.delete(connection.label)
        this.reply(connection, request.args.id, undefined, 'Browser action cancelled')
      }
      return
    }
    if (request.method === 'configure_browser') { this.reply(connection, request.id, null); return }
    const tab = connection.tabs.get(request.args.tabId ?? connection.selected)
    if (!tab) {
      assert.equal(connection.label, 'ALPHA')
      assert.equal(request.args.tabId, 21)
      connection.bound = 'different-conversation'
      this.reply(connection, request.id, undefined, 'Agent Browser tab has closed')
      return
    }
    if (connection.bound !== connection.owner) {
      connection.bound = connection.owner
      this.reply(connection, request.id, undefined, 'Switch back to the owning conversation to use its Browser tabs')
      return
    }
    if (request.method === 'get_browser_state') {
      const state = this.state(connection, tab, request.args.metadataOnly)
      if (this.injectPoison && connection.label === 'ALPHA') {
        this.injectPoison = false
        const poison = { type: 'hydra-browser-line', connectionId: connection.id,
          line: JSON.stringify({ id: request.id, ok: true, result: { ...state, header: 'POISON reply' } }) }
        this.send(poison, '0'.repeat(64))
        this.send({ ...poison, connectionId: 'unknown-private-connection' })
        this.reply(connection, this.lateReply.request.id, { ...state, header: 'POISON late reply' })
      }
      this.reply(connection, request.id, state)
      return
    }
    if (request.method === 'get_page_identity') {
      const { url, title, tabId, activeTabId, settled } = this.state(connection, tab, true)
      this.reply(connection, request.id, { url, title, tabId, activeTabId, settled })
      return
    }
    if (request.method === 'navigate') tab.url = request.args.url
    else if (request.method === 'open_new_tab') {
      assert.equal(connection.label, 'ALPHA')
      const added = { id: 12, url: request.args.url, value: '' }
      connection.tabs.set(added.id, added)
      connection.selected = added.id
    } else if (request.method === 'input_text') {
      assert.equal(request.args.tabId, connection.label === 'ALPHA' ? 11 : 21)
      assert.equal(request.args.target, '#value')
      tab.value = request.args.text
    } else if (request.method === 'click_element') {
      assert.equal(request.args.target, '#pending')
      assert.equal(this.pending.has(connection.label), false)
      this.pending.set(connection.label, { connection, request })
      return
    } else assert.fail(`Unexpected fixture operation ${request.method}`)
    this.reply(connection, request.id, { success: true, message: `${connection.label} ${request.method} completed` })
  }

  release(label) {
    const pending = this.pending.get(label)
    assert.ok(pending)
    this.pending.delete(label)
    this.reply(pending.connection, pending.request.id, { success: true, message: `Released ${label} pending action` })
  }
}
