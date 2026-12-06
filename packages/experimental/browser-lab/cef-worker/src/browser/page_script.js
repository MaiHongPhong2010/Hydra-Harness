async function (url) {
    const signal = this.signal
    const text = value => {
        let encoded
        try {
            encoded = JSON.stringify(value) ?? String(value)
        } catch {
            encoded = String(value)
        }
        return encoded.length <= 16384 ? encoded : `${encoded.slice(0, 16384)}\n(Output truncated.)`
    }
    const cancelled = { success: false, message: 'Browser JavaScript execution was cancelled.' }
    if (document.URL !== url || signal.aborted) return cancelled
    let abort
    try {
        const stopped = new Promise(resolve => {
            abort = () => resolve(cancelled)
            signal.addEventListener('abort', abort, { once: true })
        })
        const run = async () => {
            const outcome = await (async (signal) => {
                /* HYDRA_SCRIPT */
            })(signal)
            return { success: true, message: text(outcome) }
        }
        return await Promise.race([run(), stopped])
    } catch (error) {
        return { success: false, message: text(String(error)) }
    } finally {
        signal.removeEventListener('abort', abort)
    }
}
