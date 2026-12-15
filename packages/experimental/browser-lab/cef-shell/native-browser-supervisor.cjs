'use strict'

/** Require the spawned worker's PID and its independent containment acknowledgement before HWND attachment. */
function createCefIdentity(supervisorPid) {
  let announced
  let contained = false
  return {
    get pid() { return contained ? announced : undefined },
    accept(frame) {
      if (frame.type === 'cef-supervisor') {
        if (announced !== undefined || !Number.isSafeInteger(frame.pid) || frame.pid < 1 || frame.pid === supervisorPid) {
          throw new Error('Invalid CEF supervisor worker identity')
        }
        announced = frame.pid
      } else if (frame.type === 'cef-supervised') {
        if (announced === undefined || contained || frame.pid !== announced) throw new Error('CEF worker containment was not acknowledged')
        contained = true
      } else if (frame.type === 'ready' && !contained) {
        throw new Error('CEF worker became ready without supervisor containment')
      }
    },
  }
}

module.exports = { createCefIdentity }
