// @vitest-environment jsdom
import { EventEmitter } from 'node:events'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { Browser, BrowserContext, Frame, Page, Route } from 'playwright-core'
import type { BrowserState } from '@hydraharness/harness-browser'
import type { BrowserChild, LaunchOptions } from '../src/child.ts'
import { launchChromium } from '../src/chromium.ts'

const { launch } = vi.hoisted(() => ({ launch: vi.fn<() => Promise<Browser>>() }))
vi.mock('playwright-core', () => ({ chromium: { launch } }))

const options: LaunchOptions = {
  userDataDir: '/isolated/profile', width: 1000, height: 720, show: false,
  startupTimeoutMs: 2000, actionTimeoutMs: 500, readinessTimeoutMs: 500, experimentalScriptExecution: false,
}
const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC', 'base64')
const connections: BrowserChild[] = []

function element(node: HTMLElement) {
  return {
    node,
    evaluate: vi.fn(async (callback: (node: HTMLElement) => unknown) => callback(node)),
    isVisible: vi.fn(async () => !node.hidden),
    getAttribute: vi.fn(async (name: string) => node.getAttribute(name)),
    click: vi.fn(async () => {}),
    fill: vi.fn(async (_text: string) => {}),
    dispose: vi.fn(async () => {}),
  }
}

function page(html = '<input placeholder="Task"><button>Save</button>') {
  const container = document.createElement('div')
  container.innerHTML = html
  const elements: (ReturnType<typeof element> | null)[] = [...container.querySelectorAll<HTMLElement>(':scope > *')].map(element)
  const named = element(document.createElement('input'))
  const css = element(document.createElement('button'))
  const events = new EventEmitter()
  const frame = { parentFrame: () => null } as unknown as Frame
  let url = 'about:blank'
  const body = { innerText: vi.fn(async () => container.textContent ?? '') }
  const controls = {
    count: vi.fn(async () => elements.length),
    nth: vi.fn((index: number) => ({ elementHandle: async () => elements[index] ?? null })),
  }
  const remote = {
    goto: vi.fn(async (destination: string) => { url = destination; events.emit('framenavigated', frame) }),
    url: () => url,
    title: vi.fn(async () => 'Fixture'),
    route: vi.fn(async (_pattern: string, _handler: (route: Route) => Promise<unknown>) => {}),
    on: events.on.bind(events),
    mainFrame: () => frame,
    locator: vi.fn((selector: string) => selector === 'body' ? body : selector === '#css' ? css : controls),
    getByLabel: vi.fn((_name: string, _options: { exact: boolean }) => named),
    screenshot: vi.fn(async () => png),
    mouse: { wheel: vi.fn(async (_x: number, _y: number) => {}) },
    close: vi.fn(async () => {}),
  }
  return { remote, events, frame, body, controls, elements, named, css }
}

function driver(pages = [page()]) {
  const events = new EventEmitter()
  let nextPage = 0
  const context = {
    newPage: vi.fn(async () => {
      const fixture = pages[nextPage++]
      if (fixture === undefined) throw new Error('Unexpected extra page')
      return fixture.remote as unknown as Page
    }),
    setDefaultTimeout: vi.fn((_timeout: number) => {}),
  }
  // Playwright's remote classes are narrowed to the methods exercised by this transport.
  const browser = {
    newContext: vi.fn(async () => context as unknown as BrowserContext),
    once: events.once.bind(events),
    close: vi.fn(async () => { events.emit('disconnected') }),
  }
  launch.mockResolvedValue(browser as unknown as Browser)
  return { browser, context, pages }
}

async function start(hostPort?: number, signal?: AbortSignal): Promise<BrowserChild> {
  const child = await launchChromium({ ...options, signal }, hostPort)
  connections.push(child)
  return child
}

async function state(child: BrowserChild, args: Record<string, unknown> = {}): Promise<BrowserState> {
  return await child.call('get_browser_state', args) as BrowserState
}

beforeEach(() => { launch.mockReset() })
afterEach(async () => {
  await Promise.all(connections.splice(0).map(child => child.close()))
  vi.restoreAllMocks()
})

describe('Chromium startup and ownership', () => {
  it('keeps an isolated context empty until the first page action and closes its browser', async () => {
    const { browser, context } = driver()
    const child = await start()
    expect(browser.newContext).toHaveBeenCalledWith({
      viewport: { width: 1000, height: 720 }, acceptDownloads: false, serviceWorkers: 'block',
    })
    expect(context.setDefaultTimeout).toHaveBeenCalledWith(500)
    await expect(child.call('configure_browser', {})).resolves.toBeUndefined()
    expect(await state(child)).toMatchObject({ tabId: 0, activeTabId: 0, tabs: [], content: '' })
    expect(context.newPage).not.toHaveBeenCalled()
    await expect(child.call('get_page_identity', {})).rejects.toMatchObject({ code: 'BROWSER_GONE' })
    await expect(state(child, { tabId: 99 })).rejects.toMatchObject({ code: 'BROWSER_GONE' })
    await child.close()
    await child.closed
  })

  it('reports a missing Chromium installation with its cause', async () => {
    const cause = new Error('executable missing')
    launch.mockRejectedValue(cause)
    await expect(start()).rejects.toMatchObject({ code: 'BROWSER_UNAVAILABLE', cause })
  })

  it.each(['before-launch', 'after-launch', 'context-failure'])('cleans up startup failure: %s', async (phase) => {
    const { browser } = driver()
    const controller = new AbortController()
    const failure = new Error('startup cancelled')
    if (phase === 'before-launch') controller.abort(failure)
    if (phase === 'after-launch') launch.mockImplementationOnce(async () => {
      controller.abort(failure)
      return browser as unknown as Browser
    })
    if (phase === 'context-failure') browser.newContext.mockRejectedValueOnce(failure)
    await expect(start(undefined, controller.signal)).rejects.toBe(failure)
    expect(browser.close).toHaveBeenCalledTimes(phase === 'before-launch' ? 0 : 1)
  })

  it.each([null, '/relative', 'file:///private', 'https://user@example.test', 'https://:secret@example.test'])('rejects an unsafe address before creating a tab: %j', async (url) => {
    const { context } = driver()
    const child = await start()
    await expect(child.call('navigate', { url })).rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
    expect(context.newPage).not.toHaveBeenCalled()
  })

  it.each([['https://host.test', 443], ['http://host.test', 80], ['http://host.test:8123', 8123]] as const)('rejects the reserved Host port %s', async (url, port) => {
    const { context } = driver()
    const child = await start(port)
    await expect(child.call('open_new_tab', { url })).rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
    expect(context.newPage).not.toHaveBeenCalled()
  })

  it('keeps explicitly addressed tabs independent while selection and close update inventory', async () => {
    const one = page()
    const two = page()
    driver([one, two, page()])
    const child = await start()
    await child.call('navigate', { url: 'https://example.test/one' })
    await child.call('open_new_tab', {})
    expect(await child.call('get_page_identity', { tabId: 1 })).toMatchObject({ tabId: 1, activeTabId: 2 })
    await child.call('input_text', { tabId: 1, name: 'Task', text: 'first tab' })
    expect(one.named.fill).toHaveBeenCalledWith('first tab')
    expect(two.named.fill).not.toHaveBeenCalled()
    await child.call('switch_to_tab', { tabId: 1 })
    const metadata = await state(child, { metadataOnly: true })
    expect(metadata.content).toBe('')
    expect(metadata.tabs.map(tab => [tab.id, tab.active])).toEqual([[1, true], [2, false]])
    await child.call('navigate', { tabId: 1, url: 'https://example.test/updated' })
    await child.call('close_tab', { tabId: 2 })
    expect((await state(child, { metadataOnly: true })).activeTabId).toBe(1)
    await child.call('open_new_tab', { url: 'https://example.test/three' })
    await child.call('close_tab', { tabId: 3 })
    expect((await state(child, { metadataOnly: true })).activeTabId).toBe(1)
    await child.call('close_tab', { tabId: 1 })
    expect((await state(child)).tabId).toBe(0)
  })

  it.each(['get_page_identity', 'get_browser_state'])('keeps an in-flight %s read addressed to its original tab during close', async (method) => {
    const fixture = page()
    driver([fixture])
    const child = await start()
    await child.call('navigate', { url: 'https://example.test' })
    const entered = Promise.withResolvers<undefined>()
    const title = Promise.withResolvers<string>()
    fixture.remote.title.mockImplementationOnce(() => { entered.resolve(undefined); return title.promise })
    const pending = child.call(method, { tabId: 1, metadataOnly: true })
    await entered.promise
    await child.call('close_tab', { tabId: 1 })
    title.resolve('captured title')
    await expect(pending).resolves.toMatchObject({ tabId: 1, activeTabId: 1, title: 'captured title' })
  })

  it('settles concurrent close requests without reviving the closed tab', async () => {
    driver()
    const child = await start()
    await child.call('open_new_tab', {})
    await Promise.all([child.call('close_tab', { tabId: 1 }), child.call('close_tab', { tabId: 1 })])
    expect((await state(child)).tabs).toEqual([])
    await expect(child.call('get_page_identity', { tabId: 1 })).rejects.toMatchObject({ code: 'BROWSER_GONE' })
  })

  it('restricts Host traffic and top-level redirects while retaining ordinary resources and child frames', async () => {
    const fixture = page()
    driver([fixture])
    const child = await start(8123)
    await child.call('navigate', { url: 'https://example.test' })
    const handler = fixture.remote.route.mock.calls[0]![1]
    const traffic: { url: string; navigation: boolean; blocked: boolean; childFrame?: boolean; missingFrame?: boolean }[] = [
      { url: 'http://localhost:8123/private', navigation: false, blocked: true },
      { url: 'https://static.test/image.png', navigation: false, blocked: false },
      { url: 'https://example.test/next', navigation: true, blocked: false },
      { url: 'https://other.test/redirect', navigation: true, blocked: true },
      { url: 'https://other.test/frame', navigation: true, blocked: false, childFrame: true },
      { url: 'https://other.test/no-frame', navigation: true, blocked: true, missingFrame: true },
      { url: 'not a URL', navigation: true, blocked: true },
    ]
    for (const entry of traffic) {
      const route = {
        request: () => ({
          url: () => entry.url,
          isNavigationRequest: () => entry.navigation,
          frame: () => {
            if (entry.missingFrame) throw new Error('Frame not created')
            return { parentFrame: () => entry.childFrame ? fixture.frame : null }
          },
        }),
        abort: vi.fn(async (_reason: string) => {}),
        continue: vi.fn(async () => {}),
      }
      await handler(route as unknown as Route)
      expect(route.abort).toHaveBeenCalledTimes(entry.blocked ? 1 : 0)
      expect(route.continue).toHaveBeenCalledTimes(entry.blocked ? 0 : 1)
    }
    const popup = { close: vi.fn(async () => {}) }
    fixture.events.emit('popup', popup)
    expect(popup.close).toHaveBeenCalledOnce()
    popup.close.mockRejectedValueOnce(new Error('popup already gone'))
    fixture.events.emit('popup', popup)
    await Promise.resolve()
    expect((await state(child, { metadataOnly: true })).tabs).toHaveLength(1)
  })

  it('does not start or close work for an already-cancelled call', async () => {
    const { browser, context } = driver()
    const child = await start()
    await expect(child.call('open_new_tab', {}, AbortSignal.abort(new Error('already stopped')))).rejects.toThrow('already stopped')
    expect(context.newPage).not.toHaveBeenCalled()
    expect(browser.close).not.toHaveBeenCalled()
  })

  it.each([false, true])('closes the isolated browser on cancellation and retains the caller cause (closeFails=%s)', async (closeFails) => {
    const fixture = page()
    const { browser } = driver([fixture])
    const child = await start()
    const entered = Promise.withResolvers<undefined>()
    const navigation = Promise.withResolvers<undefined>()
    fixture.remote.goto.mockImplementationOnce(async () => { entered.resolve(undefined); await navigation.promise })
    if (closeFails) browser.close.mockRejectedValueOnce(new Error('browser already disconnected'))
    const controller = new AbortController()
    const pending = child.call('navigate', { url: 'https://example.test' }, controller.signal)
    const rejected = expect(pending).rejects.toThrow('user takeover')
    await entered.promise
    controller.abort(new Error('user takeover'))
    navigation.reject(new Error('target closed'))
    await rejected
    expect(browser.close).toHaveBeenCalledOnce()
    await child.close()
    await child.closed
  })
})

describe('Chromium observations and actions', () => {
  it('reads bounded labelled controls, ignores vanished/hidden handles and rejects document-stale refs', async () => {
    const fixture = page('<button aria-label=" Go  now ">ignored</button><input placeholder="Task"><button> Save   now </button><input><button hidden>hidden</button>')
    fixture.elements.splice(1, 0, null)
    driver([fixture])
    const child = await start()
    await child.call('open_new_tab', { url: 'https://example.test' })
    const observed = await state(child)
    expect(observed.content).toContain('<button> Go now')
    expect(observed.content).toContain('<input> Task')
    expect(observed.content).toContain('<button> Save now')
    expect(observed.content).not.toContain('hidden')
    const ref = Number(/\[(\d+)\]/u.exec(observed.content)![1])
    await child.call('click_element', { target: `e${ref}` })
    expect(fixture.elements[0]?.click).toHaveBeenCalledOnce()
    await child.call('input_text', { index: ref + 2, text: 'typed' })
    expect(fixture.elements[2]?.fill).toHaveBeenCalledWith('typed')
    await state(child)
    expect(fixture.elements[0]?.dispose).toHaveBeenCalledOnce()
    fixture.events.emit('framenavigated', {})
    await child.call('click_element', { target: `e${ref}` })
    fixture.elements[0]!.dispose.mockRejectedValueOnce(new Error('old execution context'))
    await child.call('navigate', { url: 'https://example.test/replaced' })
    await expect(child.call('click_element', { target: `e${ref}` })).rejects.toThrow('Observe the page')
    expect(fixture.elements[0]?.click).toHaveBeenCalledTimes(2)
  })

  it('caps observations and discards a read if its main document changes mid-capture', async () => {
    const fixture = page('<button>More</button>'.repeat(161))
    fixture.body.innerText.mockResolvedValue('x'.repeat(5100))
    driver([fixture])
    const child = await start()
    await child.call('navigate', { url: 'https://example.test' })
    const observed = await state(child)
    expect(observed.header).toHaveLength(5000)
    expect(observed.content.split('\n')).toHaveLength(160)
    fixture.body.innerText.mockImplementationOnce(async () => {
      fixture.events.emit('framenavigated', fixture.frame)
      return 'changed'
    })
    await expect(state(child)).rejects.toThrow('document changed')
  })

  it('resolves semantic targets, validates fields, protects file/password inputs and bounds scroll', async () => {
    const fixture = page()
    driver([fixture])
    const child = await start()
    await child.call('navigate', { url: 'https://example.test' })
    await child.call('click_element', { target: '#css' })
    expect(fixture.css.click).toHaveBeenCalledOnce()
    await child.call('input_text', { name: 'Task', text: 'named' })
    expect(fixture.remote.getByLabel).toHaveBeenCalledWith('Task', { exact: true })
    await child.call('fill_fields', { fields: [{ name: 'Task', text: 'one' }, { name: 'Task', text: 'two' }] })
    expect(fixture.named.fill.mock.calls).toEqual([['named'], ['one'], ['two']])
    await expect(child.call('fill_fields', { fields: null })).rejects.toThrow('Too many')
    await expect(child.call('fill_fields', { fields: Array.from({ length: 33 }, () => ({})) })).rejects.toThrow('Too many')
    for (const target of [{}, { index: 1.5 }, { index: -1 }]) {
      await expect(child.call('click_element', target)).rejects.toThrow('Observe the page')
    }
    await expect(child.call('input_text', { name: 'Task' })).rejects.toThrow('Enter text')
    fixture.named.node.setAttribute('type', 'password')
    await expect(child.call('input_text', { name: 'Task', text: 'secret' })).rejects.toThrow('unavailable')
    await child.call('click_element', { name: 'Task' })
    fixture.named.node.setAttribute('type', 'file')
    await expect(child.call('click_element', { name: 'Task' })).rejects.toThrow('unavailable')
    await child.call('scroll', {})
    await child.call('scroll', { down: false, pixels: 9000 })
    await child.call('scroll', { numPages: 2 })
    expect(fixture.remote.mouse.wheel.mock.calls).toEqual([[0, 720], [0, -8000], [0, 1440]])
    await expect(child.call('evaluate', {})).rejects.toThrow('unavailable in the headless Browser')
  })

  it('returns viewport evidence and rejects unsupported capture modes or oversized output', async () => {
    const fixture = page()
    driver([fixture])
    const child = await start()
    await child.call('navigate', { url: 'https://example.test' })
    await expect(child.call('browser_screenshot', {})).resolves.toMatchObject({
      mediaType: 'image/png', width: 1, height: 1, bytes: png.length, tabId: 1, mode: 'viewport',
    })
    await expect(child.call('browser_screenshot', { fullPage: true })).rejects.toThrow('viewport captures')
    await expect(child.call('browser_screenshot', { clip: { x: 0 } })).rejects.toThrow('viewport captures')
    fixture.remote.screenshot.mockResolvedValueOnce(Buffer.alloc(3_500_001))
    await expect(child.call('browser_screenshot', {})).rejects.toThrow('too large')
  })
})
