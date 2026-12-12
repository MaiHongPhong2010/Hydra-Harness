((program, names, dispatch, log, emitImage) => {
  const parse = JSON.parse
  const stringify = JSON.stringify
  const apply = Reflect.apply
  const own = Object.getOwnPropertyDescriptor
  const keys = Object.keys
  const define = Object.defineProperty
  const create = Object.create
  const freeze = Object.freeze
  const isArray = Array.isArray
  const join = Array.prototype.join
  const finite = Number.isFinite
  const integer = Number.isInteger
  const ErrorType = Error
  const TypeErrorType = TypeError
  const imageIds = new WeakMap()
  const weakGet = WeakMap.prototype.get
  const weakSet = WeakMap.prototype.set
  const imageId = value => value !== null && typeof value === 'object'
    ? apply(weakGet, imageIds, [value]) : undefined
  const append = (array, value) => define(array, array.length, { value, writable: true, enumerable: true, configurable: true })
  const data = (value, key) => {
    if (value === null || typeof value !== 'object') return undefined
    const descriptor = own(value, key)
    return descriptor === undefined ? undefined : descriptor.value
  }
  const encode = value => stringify(value, (_, item) => {
    if (item === undefined || typeof item === 'function' || typeof item === 'symbol'
      || (typeof item === 'number' && !finite(item))) {
      throw new TypeErrorType('Expected a JSON value')
    }
    return item
  })
  const register = (value, bindings) => {
    if (bindings === undefined) return
    if (!isArray(bindings)) throw new ErrorType('Invalid Code Mode image bindings')
    for (let index = 0; index < bindings.length; index++) {
      const binding = bindings[index]
      const path = data(binding, 'path')
      const id = data(binding, 'id')
      if (!isArray(path) || !integer(id) || id < 0 || id > 0xffffffff) {
        throw new ErrorType('Invalid Code Mode image binding')
      }
      let image = value
      for (let part = 0; part < path.length; part++) {
        if (typeof path[part] !== 'string') throw new ErrorType('Invalid Code Mode image path')
        image = data(image, path[part])
      }
      if (image === null || typeof image !== 'object') throw new ErrorType('Invalid Code Mode image value')
      const attachment = data(image, 'attachment')
      if (attachment !== null && typeof attachment === 'object') freeze(attachment)
      const legacy = data(image, 'image')
      if (legacy !== null && typeof legacy === 'object') freeze(legacy)
      freeze(image)
      apply(weakSet, imageIds, [image, id])
    }
  }
  const sdk = create(null)
  const toolNames = parse(names)
  for (let index = 0; index < toolNames.length; index++) {
    const name = toolNames[index]
    sdk[name] = async args => {
      const reply = parse(dispatch(name, encode(args)))
      if (data(reply, 'error')) throw new ErrorType(data(reply, 'value'))
      const value = data(reply, 'value')
      register(value, data(reply, 'images'))
      return value
    }
  }
  const write = line => {
    if (!log(line)) throw new ErrorType('Code Mode output exceeds the byte limit')
  }
  const print = (...items) => {
    const lines = []
    for (let index = 0; index < items.length; index++) {
      append(lines, typeof items[index] === 'string' ? items[index] : encode(items[index]))
    }
    write(apply(join, lines, [' ']))
  }
  const select = id => {
    if (!emitImage(id)) throw new ErrorType('Code Mode image selection or output limit exceeded')
  }
  const describe = (value, ancestors, nested) => {
    const id = imageId(value)
    if (id !== undefined) {
      append(nested, id)
      return '[image]'
    }
    if (value === null) return 'null'
    if (typeof value === 'string' || typeof value === 'boolean' || typeof value === 'number') return stringify(value)
    if (typeof value === 'undefined') return 'undefined'
    if (typeof value === 'function') return '[Function]'
    if (typeof value !== 'object') return '[Unsupported value]'
    for (let index = 0; index < ancestors.length; index++) {
      if (ancestors[index] === value) return '[Circular]'
    }
    append(ancestors, value)
    const array = isArray(value)
    const names = keys(value)
    const fields = []
    for (let index = 0; index < names.length; index++) {
      const key = names[index]
      const descriptor = own(value, key)
      if (descriptor === undefined) continue
      const item = own(descriptor, 'value') === undefined
        ? '[Getter/Setter]' : describe(descriptor.value, ancestors, nested)
      append(fields, array ? item : `${stringify(key)}:${item}`)
    }
    ancestors.length--
    return `${array ? '[' : '{'}${apply(join, fields, [','])}${array ? ']' : '}'}`
  }
  const inspect = (...items) => {
    const pending = []
    const flush = () => {
      if (pending.length > 0) {
        write(apply(join, pending, [' ']))
        pending.length = 0
      }
    }
    for (let index = 0; index < items.length; index++) {
      const item = items[index]
      const direct = imageId(item)
      if (direct !== undefined) {
        flush()
        select(direct)
        continue
      }
      const nested = []
      try {
        append(pending, typeof item === 'string' ? item : describe(item, [], nested))
      } catch (error) {
        flush()
        throw error
      }
      if (nested.length > 0) {
        flush()
        for (let image = 0; image < nested.length; image++) select(nested[image])
      }
    }
    flush()
    if (items.length === 0) write('')
  }
  const console = freeze({ log: print, info: print, warn: print, error: print })
  freeze(sdk)
  return (async () => {
    const value = await program(sdk, console, print, inspect)
    return value === undefined ? '' : typeof value === 'string' ? value : encode(value)
  })()
})
