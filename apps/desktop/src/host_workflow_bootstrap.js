// DSL semantics: deepseek-ai/deepseek-harness da0d9842537f4ce472691d53ad9467eaa5a0b0a8,
// packages/workflow/workflow-ptc/src/{runtime,guest,realm}.ts.
// Evaluate this factory with send(operation, JSON)->requestId. prepare(initJSON)
// compiles without executing; run(initJSON) returns Promise<WorkflowResult JSON>.
// settle(id, JSON) accepts {ok:true,value} or {ok:false,error:{message,code?}}.
// startChild resolves {callId,childId}; childResult resolves {output,structured?,stopReason};
// disposeChild and progress resolve null. Progress is an ordered event array.
// The enclosing worker owns CPU/memory limits, cancellation and unfinished child cleanup.
((send) => {
  const parse = JSON.parse
  const stringify = JSON.stringify
  const AsyncFunction = Object.getPrototypeOf(async function () {}).constructor
  const own = (value, key) => Object.prototype.hasOwnProperty.call(value, key)
  const pending = new Map()
  const fatalErrors = new WeakSet()
  let prepared
  let running = false
  let cancelled
  let started = 0
  let active = 0
  let currentPhase
  const slotWaiters = []
  let progressQueue = []
  let progressFlight
  let progressFailure

  function failure(message, code) {
    const error = new Error(message)
    error.name = 'WorkflowError'
    error.code = code
    fatalErrors.add(error)
    return error
  }

  function renderThrown(error) {
    try {
      if (typeof error?.stack === 'string' && error.stack.length > 0) return error.stack
      if (typeof error?.message === 'string' && error.message.length > 0) return error.message
      return String(error)
    } catch {
      return '[unrenderable thrown value]'
    }
  }

  function contain(promise) {
    promise.catch(() => {})
    return promise
  }

  function checkCancelled() {
    if (cancelled !== undefined) throw cancelled
  }

  function request(operation, value) {
    return contain(new Promise((resolve, reject) => {
      const id = send(operation, stringify(value))
      if (typeof id !== 'string' || pending.has(id)) {
        reject(failure('Invalid workflow broker request identity', 'RUN_FAILED'))
        return
      }
      pending.set(id, { resolve, reject })
    }))
  }

  function settle(id, replyJSON) {
    const waiting = pending.get(id)
    if (waiting === undefined) return false
    pending.delete(id)
    try {
      const reply = parse(replyJSON)
      if (reply?.ok === true && own(reply, 'value')) waiting.resolve(reply.value)
      else if (reply?.ok === false && typeof reply.error?.message === 'string') {
        waiting.reject(failure(reply.error.message, typeof reply.error.code === 'string' ? reply.error.code : 'RUN_FAILED'))
      } else waiting.reject(failure('Invalid workflow broker response', 'RUN_FAILED'))
    } catch {
      waiting.reject(failure('Invalid workflow broker response', 'RUN_FAILED'))
    }
    return true
  }

  function flushProgress() {
    if (progressFlight !== undefined || progressQueue.length === 0 || progressFailure !== undefined) return
    const batch = progressQueue
    progressQueue = []
    progressFlight = request('progress', batch).then(
      () => { progressFlight = undefined; flushProgress() },
      error => {
        progressFailure = renderThrown(error)
        progressQueue = []
        progressFlight = undefined
      },
    )
  }

  function progress(event) {
    if (progressFailure !== undefined) return
    progressQueue.push(event)
    flushProgress()
  }

  async function drainProgress() {
    while (progressFlight !== undefined) await progressFlight
  }

  function phase(title) {
    checkCancelled()
    if (typeof title !== 'string' || title.length === 0) {
      throw failure('phase() requires a non-empty title string', 'INVALID_ARGUMENT')
    }
    currentPhase = title
    progress({ type: 'phase', title })
  }

  function log(message) {
    checkCancelled()
    if (typeof message !== 'string') throw failure('log() requires a message string', 'INVALID_ARGUMENT')
    progress({ type: 'log', message })
  }

  function materialize(value, root) {
    const ancestors = new Set()
    const bad = (path, message) => { throw new Error(`${path}: ${message}`) }
    function copy(item, path) {
      switch (typeof item) {
        case 'string':
        case 'boolean': return item
        case 'number':
          if (!Number.isFinite(item)) bad(path, 'non-finite numbers are not JSON data')
          return item
        case 'object': break
        default: bad(path, `${typeof item} is not plain JSON data`)
      }
      if (item === null) return null
      if (ancestors.has(item)) bad(path, 'circular references are not JSON data')
      if (Object.getOwnPropertySymbols(item).length > 0) bad(path, 'symbol-keyed properties are not plain JSON data')
      ancestors.add(item)
      try {
        if (Array.isArray(item)) {
          const result = []
          for (let index = 0; index < item.length; index++) {
            if (!own(item, index)) bad(`${path}[${index}]`, 'sparse arrays are not JSON data')
            result.push(copy(item[index], `${path}[${index}]`))
          }
          if (Object.keys(item).some(key => String(Number(key)) !== key || !Number.isInteger(Number(key))
            || Number(key) < 0 || Number(key) >= item.length)) {
            bad(path, 'arrays with non-index properties are not JSON data')
          }
          return result
        }
        const prototype = Object.getPrototypeOf(item)
        if (prototype !== null && Object.getPrototypeOf(prototype) !== null) {
          bad(path, 'only plain objects and arrays are JSON data (exotic prototype)')
        }
        const result = {}
        for (const key of Object.keys(item)) {
          Object.defineProperty(result, key, {
            value: copy(item[key], `${path}.${key}`), enumerable: true, writable: true, configurable: true,
          })
        }
        return result
      } finally {
        ancestors.delete(item)
      }
    }
    if (value === undefined) return undefined
    try { return copy(value, root) }
    catch (error) { throw new Error(`${root}: ${renderThrown(error)}`) }
  }

  // The guest checks the same object-rooted schema vocabulary before starting a child.
  // The broker independently validates all requests before granting child capabilities.
  function assertSchema(schema) {
    const scalar = (type, value) => type === 'null' ? value === null
      : type === 'integer' ? typeof value === 'number' && Number.isInteger(value) && !Object.is(value, -0)
        : type === 'number' ? typeof value === 'number' && Number.isFinite(value) && !Object.is(value, -0)
          : typeof value === type
    const constraints = ['properties', 'required', 'additionalProperties', 'items', 'enum', 'const', 'minimum', 'maximum']
    const annotations = ['description', 'title', 'default', 'examples']
    const allowedFor = {
      properties: ['object'], required: ['object'], additionalProperties: ['object'], items: ['array'],
      enum: ['string', 'number', 'integer', 'boolean', 'null'], const: ['string', 'number', 'integer', 'boolean', 'null'],
      minimum: ['number', 'integer'], maximum: ['number', 'integer'],
    }
    const object = item => item !== null && typeof item === 'object' && !Array.isArray(item)
    const bad = message => { throw failure(`agent() schema is outside the supported subset — ${message}`, 'UNSUPPORTED_SCHEMA') }
    if (!object(schema) || schema.type !== 'object') bad('schema.type must be "object"')
    const queue = [{ node: schema, path: 'schema' }]
    while (queue.length > 0) {
      const { node, path } = queue.pop()
      if (!object(node)) bad(`${path} must be a schema object`)
      for (const key of Object.keys(node)) {
        if (!['type', 'oneOf', ...constraints, ...annotations].includes(key)) bad(`${path}.${key} is not a supported keyword`)
      }
      for (const key of ['description', 'title']) {
        if (own(node, key) && typeof node[key] !== 'string') bad(`${path}.${key} must be a string`)
      }
      if (own(node, 'oneOf')) {
        if (own(node, 'type') || constraints.some(key => own(node, key))) bad(`${path}.oneOf has unsupported sibling constraints`)
        if (!Array.isArray(node.oneOf) || node.oneOf.length < 2) bad(`${path}.oneOf requires at least two schemas`)
        node.oneOf.forEach((branch, index) => queue.push({ node: branch, path: `${path}.oneOf[${index}]` }))
        continue
      }
      if (!own(node, 'type')) {
        if (constraints.some(key => own(node, key))) bad(`${path} constraints require a type`)
        continue
      }
      if (!['object', 'array', 'string', 'number', 'integer', 'boolean', 'null'].includes(node.type)) bad(`${path}.type is unsupported`)
      for (const key of constraints) {
        if (own(node, key) && !allowedFor[key].includes(node.type)) bad(`${path}.${key} is unsupported for this type`)
      }
      if (node.type === 'object') {
        const properties = own(node, 'properties') ? node.properties : {}
        if (!object(properties)) bad(`${path}.properties must be an object`)
        for (const key of Object.keys(properties)) queue.push({ node: properties[key], path: `${path}.properties.${key}` })
        if (own(node, 'required') && (!Array.isArray(node.required)
          || node.required.some(key => typeof key !== 'string' || !own(properties, key)))) {
          bad(`${path}.required must name declared properties`)
        }
        if (own(node, 'additionalProperties') && typeof node.additionalProperties !== 'boolean') bad(`${path}.additionalProperties must be a boolean`)
      } else if (node.type === 'array') {
        if (own(node, 'items')) queue.push({ node: node.items, path: `${path}.items` })
      } else {
        if (own(node, 'enum') && (!Array.isArray(node.enum) || node.enum.length === 0
          || node.enum.some(value => !scalar(node.type, value)))) bad(`${path}.enum has invalid values`)
        if (own(node, 'const') && (!scalar(node.type, node.const)
          || (own(node, 'enum') && !node.enum.includes(node.const)))) bad(`${path}.const has an invalid value`)
        for (const key of ['minimum', 'maximum']) {
          if (own(node, key) && !scalar('number', node[key])) bad(`${path}.${key} must be a finite JSON number`)
        }
      }
    }
  }

  function agentOptions(raw) {
    if (raw === undefined) return {}
    let options
    try { options = materialize(raw, 'agent() options') }
    catch (error) { throw failure(`agent() options must be plain JSON data — ${renderThrown(error)}`, 'INVALID_ARGUMENT') }
    if (options === null || typeof options !== 'object' || Array.isArray(options)) {
      throw failure('agent() options must be an object', 'INVALID_ARGUMENT')
    }
    for (const key of Object.keys(options)) {
      if (!['label', 'phase', 'schema', 'provider', 'model'].includes(key)) {
        throw failure(`agent() option "${key}" is not supported (supported: label, phase, schema, provider, model)`, 'UNSUPPORTED_OPTION')
      }
    }
    for (const key of ['label', 'phase', 'provider', 'model']) {
      if (own(options, key) && typeof options[key] !== 'string') throw failure(`agent() option "${key}" must be a string`, 'INVALID_ARGUMENT')
    }
    if (own(options, 'schema')) assertSchema(options.schema)
    return options
  }

  function acquireSlot() {
    checkCancelled()
    if (active < prepared.init.limits.maxConcurrentAgents) {
      active++
      return Promise.resolve()
    }
    return new Promise((resolve, reject) => slotWaiters.push({ resolve, reject }))
  }

  function releaseSlot() {
    active--
    const next = slotWaiters.shift()
    if (next !== undefined) {
      active++
      next.resolve()
    }
  }

  async function agentImpl(prompt, rawOptions) {
    checkCancelled()
    if (typeof prompt !== 'string' || prompt.length === 0) throw failure('agent() requires a non-empty prompt string', 'INVALID_ARGUMENT')
    const options = agentOptions(rawOptions)
    if (started >= prepared.init.limits.maxTotalAgents) throw failure('This run reached its total agent cap', 'AGENT_CAP')
    const seq = ++started
    const firstLine = prompt.split('\n', 1)[0]
    const label = options.label ?? (firstLine.length <= 48 ? firstLine : `${firstLine.slice(0, 47)}…`)
    const capturedPhase = options.phase ?? currentPhase
    await acquireSlot()
    try {
      checkCancelled()
      const childRequest = { prompt }
      for (const key of ['schema', 'provider', 'model']) if (own(options, key)) childRequest[key] = options[key]
      let child
      try { child = await request('startChild', childRequest) }
      catch (error) { throw failure(`agent() could not start a child: ${renderThrown(error)}`, 'AGENT_START') }
      const resultPromise = request('childResult', { callId: child.callId })
      const info = { seq, label, childId: child.childId }
      if (capturedPhase !== undefined) info.phase = capturedPhase
      progress({ type: 'agent-start', info })
      try {
        let result
        try { result = await resultPromise }
        catch (error) {
          progress({ type: 'agent-end', info: { ...info, outcome: 'failed' } })
          throw failure(`child agent run failed: ${renderThrown(error)}`, 'AGENT_RESULT')
        }
        const completed = result.stopReason === 'completed' && (!own(options, 'schema') || own(result, 'structured'))
        progress({ type: 'agent-end', info: { ...info, outcome: completed ? 'completed' : 'failed' } })
        if (!completed) return null
        return own(options, 'schema') ? result.structured
          : result.output.filter(block => block.type === 'text').map(block => block.text).join('')
      } finally {
        await drainProgress()
        await request('disposeChild', { callId: child.callId })
      }
    } finally {
      releaseSlot()
    }
  }

  function itemCap(length, hook) {
    if (length > prepared.init.limits.maxItemsPerCall) throw failure(`${hook} exceeded the per-call item cap`, 'ITEM_CAP')
  }

  async function parallelImpl(thunks) {
    checkCancelled()
    if (!Array.isArray(thunks)) throw failure('parallel() requires an array of zero-argument functions', 'INVALID_ARGUMENT')
    itemCap(thunks.length, 'parallel()')
    thunks.forEach((thunk, index) => {
      if (typeof thunk !== 'function') throw failure(`parallel() item ${index} is not a function`, 'INVALID_ARGUMENT')
    })
    return Promise.all(thunks.map(async thunk => {
      try { return await thunk() }
      catch (error) {
        if (fatalErrors.has(error)) throw error
        return null
      }
    }))
  }

  async function pipelineImpl(items, stages) {
    checkCancelled()
    if (!Array.isArray(items)) throw failure('pipeline() requires an items array', 'INVALID_ARGUMENT')
    itemCap(items.length, 'pipeline()')
    if (stages.length === 0) throw failure('pipeline() requires at least one stage function', 'INVALID_ARGUMENT')
    stages.forEach((stage, index) => {
      if (typeof stage !== 'function') throw failure(`pipeline() stage ${index} is not a function`, 'INVALID_ARGUMENT')
    })
    return Promise.all(items.map(async (item, index) => {
      let value = item
      try {
        for (const stage of stages) value = await stage(value, item, index)
        return value
      } catch (error) {
        if (fatalErrors.has(error)) throw error
        return null
      }
    }))
  }

  function prepare(initJSON) {
    if (running) throw failure('The workflow has already started', 'INVALID_ARGUMENT')
    const init = parse(initJSON)
    if (typeof init?.body !== 'string') throw failure('The workflow body must be JavaScript text', 'SCRIPT_PARSE')
    for (const key of ['maxConcurrentAgents', 'maxTotalAgents', 'maxItemsPerCall', 'syncTimeoutMs']) {
      if (!Number.isSafeInteger(init.limits?.[key]) || init.limits[key] < 1) throw failure('Invalid workflow helper limits', 'INVALID_ARGUMENT')
    }
    let program
    try { program = new AsyncFunction('agent', 'parallel', 'pipeline', 'phase', 'log', 'args', init.body) }
    catch (error) { throw failure(`workflow script does not parse: ${renderThrown(error)}`, 'SCRIPT_PARSE') }
    prepared = { initJSON, init, program }
    return true
  }

  async function run(initJSON) {
    if (running) throw failure('The workflow has already started', 'INVALID_ARGUMENT')
    if (prepared === undefined || prepared.initJSON !== initJSON) prepare(initJSON)
    running = true
    let result
    try {
      checkCancelled()
      const raw = await contain(prepared.program(
        Object.freeze((prompt, options) => contain(agentImpl(prompt, options))),
        Object.freeze(thunks => contain(parallelImpl(thunks))),
        Object.freeze((items, ...stages) => contain(pipelineImpl(items, stages))),
        Object.freeze(phase), Object.freeze(log), prepared.init.args,
      ))
      checkCancelled()
      let value
      try { value = raw === undefined ? null : materialize(raw, 'workflow result') }
      catch (error) { throw failure(`The workflow return value is not plain JSON data — ${renderThrown(error)}`, 'RESULT_UNSERIALIZABLE') }
      result = { value, stopReason: 'completed', agentsStarted: started }
    } catch (caught) {
      const error = cancelled ?? caught
      result = { value: null, stopReason: cancelled === undefined ? 'error' : 'cancelled', error: renderThrown(error), agentsStarted: started }
      if (fatalErrors.has(error)) result.errorCode = error.code
    }
    await drainProgress()
    if (progressFailure !== undefined && cancelled === undefined) {
      result = { value: null, stopReason: 'error', error: progressFailure, agentsStarted: started }
    }
    return stringify(result)
  }

  function cancel(reason) {
    if (cancelled !== undefined) return false
    cancelled = failure(`workflow run cancelled: ${typeof reason === 'string' ? reason : 'cancelled'}`, 'CANCELLED')
    for (const waiting of pending.values()) waiting.reject(cancelled)
    pending.clear()
    for (const waiting of slotWaiters.splice(0)) waiting.reject(cancelled)
    return true
  }

  return Object.freeze({ prepare, run, settle, cancel })
})
