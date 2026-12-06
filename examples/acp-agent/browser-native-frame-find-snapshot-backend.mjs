/** Supply native editor results from one iframe ref through the managed Desktop transport. */
import assert from 'node:assert/strict'
import { ScriptedChild } from './browser-snapshot-backend.mjs'

class FrameFindChild extends ScriptedChild {
  observed = false
  filled = false

  constructor() {
    super(false, { agentNetworkObservation: true, agentNetworkBodyReads: true })
  }

  answer(method, args) {
    if (method === 'find_element') {
      assert.equal(args.text, 'Requester')
      assert.equal(args.tabId, 1)
      this.observed = true
      return { success: true, message: 'Document and same-origin iframes 7: 2 matching nodes.\n'
        + '[ref=e7f1]<input> Requester\n[ref=e7i2]<div> (iframe) Requester\n'
        + 'Use observed refs as targets. Find again after the page changes.'
        + ' Use iframe refs for click, hover or supported form actions. Other iframe matches are read-only.' }
    }
    if (method === 'input_text') {
      assert.ok(this.observed)
      assert.equal(args.tabId, 1)
      assert.equal(args.target, 'e7i2')
      assert.equal(args.text, this.filled ? 'Stale' : 'Ada')
      if (this.filled) return { success: false, message: 'The iframe field changed. Find it again before acting.' }
      this.filled = true
      return { success: true, message: 'Entered text' }
    }
    const result = super.answer(method, args)
    if (method === 'get_browser_state') result.tabs[0].panelSelected = false
    return result
  }
}

/** Cordis plugin name. */
export const name = 'browser-native-frame-find-snapshot-backend'
/** The real Browser service whose Desktop transport the snapshot supplies. */
export const inject = ['browsers']

/** Supply a managed child after the Browser service selects the native transport.
 * @param {import('@hydraharness/cordis').Context} ctx - assembled ACP application.
 */
export function apply(ctx) {
  const bridge = process.env.HYDRA_DESKTOP_BROWSER_BRIDGE
  assert.equal(bridge, 'stdio')
  process.env.HYDRA_DESKTOP_BROWSER_BRIDGE = ''
  ctx.browsers.spawnChild = () => new FrameFindChild()
  ctx.effect(() => () => { process.env.HYDRA_DESKTOP_BROWSER_BRIDGE = bridge })
}
