/** Headless Chromium transport for standalone profiles. */
import { chromium } from 'playwright-core'
import type { BrowserContext, ElementHandle, Page } from 'playwright-core'
import { BrowserError } from '@hydraharness/harness-browser'
import type { BrowserChild, LaunchOptions } from './child.ts'

interface Tab {
  id: number
  page: Page
  origin?: string | undefined
  document: number
  elements: (ElementHandle<HTMLElement | SVGElement> | null)[]
}

const CONTROLS = 'a[href],button,input:not([type=hidden]),textarea,select,[role=button],[contenteditable=true]'
const MAX_ELEMENTS = 160

function isHostPort(url: URL | null, hostPort: number | undefined): boolean {
  return url !== null && hostPort === Number(url.port || (url.protocol === 'https:' ? 443 : 80))
}

function webUrl(value: unknown, hostPort: number | undefined): URL {
  const url = typeof value === 'string' ? URL.parse(value) : null
  if (url === null || !['http:', 'https:'].includes(url.protocol) || url.username || url.password) {
    throw new BrowserError('Enter an absolute HTTP or HTTPS page address.', 'BROWSER_POLICY_DENIED')
  }
  if (isHostPort(url, hostPort)) {
    throw new BrowserError('The Hydra Host address cannot be opened in the Browser.', 'BROWSER_POLICY_DENIED')
  }
  return url
}

function target(tab: Tab, args: Record<string, unknown>): ElementHandle | undefined {
  const ref = typeof args.target === 'string' ? /^e(\d+)$/u.exec(args.target) : null
  const index = ref === null ? args.index : Number(ref[1])
  return typeof index === 'number' && Number.isSafeInteger(index)
    ? tab.elements[index - tab.document * MAX_ELEMENTS] ?? undefined : undefined
}

async function navigate(tab: Tab, url: URL): Promise<void> {
  tab.origin = url.origin
  await tab.page.goto(url.href, { waitUntil: 'domcontentloaded' })
}

async function inspect(tab: Tab): Promise<{ content: string; header: string }> {
  const document = tab.document
  const count = Math.min(await tab.page.locator(CONTROLS).count(), MAX_ELEMENTS)
  const handles = await Promise.all(Array.from({ length: count }, (_, index) =>
    tab.page.locator(CONTROLS).nth(index).elementHandle()))
  const lines = await Promise.all(handles.map(async (element, index) => {
    if (element === null || !await element.isVisible()) return ''
    const { name, label } = await element.evaluate(node => ({
      name: node.localName,
      label: (node.getAttribute('aria-label') || node.getAttribute('placeholder') || node.textContent || '')
        .trim().replace(/\s+/gu, ' ').slice(0, 160),
    }))
    return `[${document * MAX_ELEMENTS + index}]<${name}> ${label}`
  }))
  const header = (await tab.page.locator('body').innerText()).slice(0, 5000)
  if (tab.document !== document) {
    await Promise.all(handles.filter(element => element !== null).map(element => element.dispose()))
    throw new Error('Browser document changed. Observe the page again.')
  }
  const previous = tab.elements
  tab.elements = handles
  await Promise.all(previous.filter(element => element !== null).map(element => element.dispose()))
  return { header, content: lines.filter(Boolean).join('\n') }
}

async function operation(tab: Tab, args: Record<string, unknown>, method: 'click' | 'fill'): Promise<void> {
  const observed = target(tab, args)
  const selected = typeof args.target === 'string' && !/^e\d+$/u.test(args.target)
    ? tab.page.locator(args.target)
    : typeof args.name === 'string' ? tab.page.getByLabel(args.name, { exact: true })
      : undefined
  const element = observed ?? selected
  if (element === undefined) throw new Error('Observe the page and choose a current element.')
  const type = await element.getAttribute('type')
  if (type === 'file' || type === 'password' && method === 'fill') throw new Error('This input is unavailable to Browser tools.')
  if (method === 'click') await element.click()
  else if (typeof args.text === 'string') await element.fill(args.text)
  else throw new Error('Enter text for the selected field.')
}

/**
 * Start a separate headless Chromium context for an agent.
 *
 * @param options - process and action deadlines for the owner.
 * @param hostPort - port reserved for the local Hydra Host, if present.
 * @returns an isolated Browser connection backed by an installed Playwright Chromium.
 */
export async function launchChromium(options: LaunchOptions, hostPort?: number): Promise<BrowserChild> {
  options.signal?.throwIfAborted()
  let browser
  try {
    browser = await chromium.launch({ headless: true, timeout: options.startupTimeoutMs })
  } catch (cause) {
    throw new BrowserError('Playwright Chromium is unavailable. Install the Chromium browser with Playwright.',
      'BROWSER_UNAVAILABLE', { cause })
  }
  let context: BrowserContext
  try {
    options.signal?.throwIfAborted()
    context = await browser.newContext({
      viewport: { width: 1000, height: 720 },
      acceptDownloads: false,
      serviceWorkers: 'block',
    })
    context.setDefaultTimeout(options.actionTimeoutMs)
  } catch (error) {
    await browser.close()
    throw error
  }
  const ended = Promise.withResolvers<void>()
  browser.once('disconnected', () => { ended.resolve() })
  const tabs = new Map<number, Tab>()
  let next = 0
  let nextDocument = 0
  let active: number | undefined
  const open = async () => {
    const id = ++next
    const page = await context.newPage()
    const tab: Tab = { id, page, document: ++nextDocument, elements: [] }
    await page.route('**/*', async (route) => {
      const request = route.request()
      const url = URL.parse(request.url())
      if (isHostPort(url, hostPort)) return route.abort('blockedbyclient')
      if (!request.isNavigationRequest()) return route.continue()
      let topLevel = true
      try { topLevel = request.frame().parentFrame() === null } catch { /* Navigation before frame creation. */ }
      if (topLevel && url?.origin !== tab.origin) return route.abort('blockedbyclient')
      return route.continue()
    })
    page.on('popup', (popup) => { void popup.close().catch(() => {}) })
    page.on('framenavigated', (frame) => {
      if (frame === page.mainFrame()) {
        tab.document = ++nextDocument
        for (const element of tab.elements.splice(0)) void element?.dispose().catch(() => {})
      }
    })
    tabs.set(id, tab)
    active = id
    return tab
  }

  const call = async (method: string, args: Record<string, unknown>): Promise<unknown> => {
    if (method === 'configure_browser') return
    let tab = tabs.get(typeof args.tabId === 'number' ? args.tabId : active ?? -1)
    if (method === 'open_new_tab' || method === 'navigate' && tab === undefined && args.tabId === undefined) {
      const initial = args.url === undefined ? undefined : webUrl(args.url, hostPort)
      tab = await open()
      if (initial !== undefined) await navigate(tab, initial)
      return { success: true, message: method === 'open_new_tab' ? 'Opened a tab' : 'Navigated' }
    }
    if (method === 'get_browser_state' && tab === undefined && args.tabId === undefined) {
      return { url: '', title: '', header: '', content: '', footer: '', tabs: [], tabId: 0,
        activeTabId: 0, settled: true, capturedAt: new Date().toISOString() }
    }
    if (tab === undefined) throw new BrowserError('The Browser tab has closed.', 'BROWSER_GONE')
    const { page, id } = tab
    switch (method) {
      case 'switch_to_tab': active = id; break
      case 'close_tab':
        await page.close()
        tabs.delete(id)
        active = tabs.has(active ?? -1) ? active : [...tabs.keys()].at(-1)
        break
      case 'navigate': await navigate(tab, webUrl(args.url, hostPort)); break
      case 'click_element': await operation(tab, args, 'click'); break
      case 'input_text': await operation(tab, args, 'fill'); break
      case 'fill_fields':
        if (!Array.isArray(args.fields) || args.fields.length > 32) throw new Error('Too many Browser fields.')
        for (const field of args.fields as Record<string, unknown>[]) await operation(tab, field, 'fill')
        break
      case 'scroll':
        await page.mouse.wheel(0, (args.down === false ? -1 : 1) *
          Math.min(8000, typeof args.pixels === 'number' ? args.pixels : 720 * Number(args.numPages ?? 1)))
        break
      case 'get_page_identity':
        return { url: page.url(), title: await page.title(), tabId: id, activeTabId: active ?? id, settled: true }
      case 'get_browser_state': {
        const state = args.metadataOnly === true ? { content: '', header: '' } : await inspect(tab)
        return { ...state, url: page.url(), title: await page.title(), footer: '', tabId: id, activeTabId: active ?? id,
          settled: true, capturedAt: new Date().toISOString(),
          tabs: await Promise.all([...tabs.values()].map(async entry => ({
            id: entry.id, url: entry.page.url(), title: await entry.page.title(), active: entry.id === active,
            status: 'complete',
          }))),
        }
      }
      case 'browser_screenshot': {
        if (args.fullPage === true || args.clip !== undefined) throw new Error('This Browser supports viewport captures.')
        const png = await page.screenshot({ type: 'png' })
        if (png.length > 3_500_000) throw new Error('Browser screenshot is too large.')
        return { mediaType: 'image/png', data: png.toString('base64'), bytes: png.length,
          width: png.readUInt32BE(16), height: png.readUInt32BE(20), tabId: id,
          mode: 'viewport', url: page.url(), title: await page.title(), capturedAt: new Date().toISOString(),
        }
      }
      default: throw new Error('This operation is unavailable in the headless Browser.')
    }
    return { success: true, message: 'Browser action completed' }
  }

  const close = () => browser.close()
  return {
    call: async (method, args, signal) => {
      signal?.throwIfAborted()
      const abort = () => { void close().catch(() => {}) }
      signal?.addEventListener('abort', abort, { once: true })
      try {
        return await call(method, args)
      } finally {
        signal?.removeEventListener('abort', abort)
        signal?.throwIfAborted()
      }
    },
    close,
    closed: ended.promise,
  }
}
