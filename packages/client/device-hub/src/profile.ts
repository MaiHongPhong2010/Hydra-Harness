/** Transactional origin-local browser profile identity. */

const DATABASE = 'hydra-device-hub'
const STORE = 'identity'
const KEY = 'browser-profile'
const UUID = /^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/u

/**
 * Read or create the private recognition key in one serialized read-write transaction.
 * @param signal - cancels pending browser storage work.
 * @returns the shared key, or undefined when browser storage is unavailable.
 */
export async function browserProfileKey(signal: AbortSignal): Promise<string | undefined> {
  if (typeof indexedDB === 'undefined' || typeof crypto === 'undefined'
    || typeof crypto.randomUUID !== 'function' || signal.aborted) return undefined
  let database: IDBDatabase | undefined
  try {
    database = await open(signal)
    return await identify(database, signal)
  } catch {
    // Browser storage denial or cancellation leaves this connection provisionally identified.
    return undefined
  } finally {
    database?.close()
  }
}

function open(signal: AbortSignal): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    const request = indexedDB.open(DATABASE, 1)
    const aborted = (): void => { reject(new Error('Device profile storage was cancelled.')) }
    signal.addEventListener('abort', aborted, { once: true })
    request.onupgradeneeded = () => { request.result.createObjectStore(STORE) }
    request.onerror = () => {
      signal.removeEventListener('abort', aborted)
      reject(request.error ?? new Error('Device profile storage failed.'))
    }
    request.onsuccess = () => {
      signal.removeEventListener('abort', aborted)
      const database = request.result
      database.onversionchange = () => { database.close() }
      if (signal.aborted) {
        database.close()
        reject(new Error('Device profile storage was cancelled.'))
      } else resolve(database)
    }
    if (signal.aborted) aborted()
  })
}

function identify(database: IDBDatabase, signal: AbortSignal): Promise<string> {
  return new Promise((resolve, reject) => {
    const transaction = database.transaction(STORE, 'readwrite')
    const store = transaction.objectStore(STORE)
    const request = store.get(KEY)
    let key: string
    const aborted = (): void => { transaction.abort() }
    signal.addEventListener('abort', aborted, { once: true })
    request.onsuccess = () => {
      key = typeof request.result === 'string' && UUID.test(request.result) ? request.result : crypto.randomUUID()
      if (key !== request.result) store.put(key, KEY)
    }
    transaction.oncomplete = () => {
      signal.removeEventListener('abort', aborted)
      resolve(key)
    }
    transaction.onabort = transaction.onerror = () => {
      signal.removeEventListener('abort', aborted)
      reject(transaction.error ?? new Error('Device profile storage was cancelled.'))
    }
    if (signal.aborted) aborted()
  })
}
