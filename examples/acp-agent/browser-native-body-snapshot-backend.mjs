/** Native body protocol behind the real Browser service, approvals and ACP transport. */
import assert from 'node:assert/strict'
import { ScriptedChild } from './browser-snapshot-backend.mjs'

const PERMIT = 'a'.repeat(32)
const ORIGIN = 'https://shop.test'

class NativeBodyChild extends ScriptedChild {
  pending
  receipt

  constructor() {
    super(false, { agentNetworkObservation: true, agentNetworkBodyReads: true })
  }

  answer(method, args) {
    if (method === 'get_network_body_target') {
      assert.ok([3, 4, 5].includes(args.index))
      assert.equal(args.tabId, 1)
      const target = { tabId: 1, origin: ORIGIN, document: 7, controlRevision: 0, index: args.index,
        part: args.index === 5 ? 'request-body' : 'response-body', url: ORIGIN + '/api/order', permit: PERMIT }
      assert.equal(args.part, target.part)
      this.pending = target
      return target
    }
    if (method === 'network_request') {
      assert.notEqual(args.index, 4, 'The rejected body must never execute')
      assert.ok(this.pending)
      assert.deepEqual(args, { tabId: 1, index: this.pending.index, part: this.pending.part,
        expectedOrigin: ORIGIN, expectedDocument: 7, expectedControlRevision: 0, bodyPermit: PERMIT })
      this.receipt = this.pending
      this.pending = undefined
      return { success: true, message: args.index === 5 ? 'Request body [5]\napproved=fixture' : 'Response body [3]\n{"public":true}' }
    }
    if (method === 'get_browser_state') {
      if (args.bodyPermit !== undefined) {
        assert.ok(this.receipt)
        assert.equal(args.metadataOnly, true)
        assert.equal(args.tabId, 1)
        assert.equal(args.expectedOrigin, ORIGIN)
        assert.equal(args.expectedDocument, 7)
        assert.equal(args.expectedControlRevision, 0)
        assert.equal(args.bodyPermit, PERMIT)
        assert.equal(args.networkBodyIndex, this.receipt.index)
        assert.equal(args.networkBodyPart, this.receipt.part)
        this.receipt = undefined
      }
      return { url: ORIGIN + '/order', title: 'Order form', tabId: 1, activeTabId: 2,
        tabs: [{ id: 1, url: ORIGIN + '/order', title: 'Order form', status: 'complete', active: false }],
        settled: true, content: '', header: '', footer: '', capturedAt: '2026-08-24T00:00:00.000Z' }
    }
    return super.answer(method, args)
  }
}

/** Cordis plugin identity. */
export const name = 'browser-native-body-snapshot-backend'
/** The real service retains its native path while its process transport is scripted. */
export const inject = ['browsers']

/** Use the established managed-child seam without a real Desktop pipe.
 * @param {import('@hydraharness/cordis').Context} ctx - assembled ACP application.
 */
export function apply(ctx) {
  const bridge = process.env.HYDRA_DESKTOP_BROWSER_BRIDGE
  assert.equal(bridge, 'stdio')
  // The service captures native mode at construction; only the child process is replaced.
  process.env.HYDRA_DESKTOP_BROWSER_BRIDGE = ''
  ctx.browsers.spawnChild = () => new NativeBodyChild()
  ctx.effect(() => () => { process.env.HYDRA_DESKTOP_BROWSER_BRIDGE = bridge })
}
