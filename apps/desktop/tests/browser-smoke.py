"""Exercise isolated Browser tabs and attachment downloads through XTest."""
from array import array
from base64 import b64decode
from email import policy
from email.parser import BytesParser
from html import escape
from http.cookies import SimpleCookie
from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
from subprocess import DEVNULL, Popen, PIPE, run as run_command, TimeoutExpired
import sys
import tempfile
from threading import Event, Thread
from unicodedata import normalize
from urllib.parse import parse_qs, urlsplit

from profile_account_fixture import ProfileAccountFixture


TITLES = {"/a": "Browser fixture A", "/b": "Browser fixture B", "/history": "Browser history fixture",
          "/downloads": "Download fixture", "/legacy-visit": "Electron legacy visit", "/visit-remove": "Visit to remove",
          "/tab-menu-a": "Tab menu fixture A", "/tab-menu-b": "Tab menu fixture B"}
REPORT = "Download fixture contents.\n"
LEGACY_REPORT = "Electron download fixture contents.\n"
ICONS = {
    "/fixture-icon-a.png": b64decode("iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAGUlEQVR4nGM85CzJQApgIkn1qIZRDUNKAwCeigE+BKCynAAAAABJRU5ErkJggg=="),
    "/fixture-icon-b.png": b64decode("iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAGUlEQVR4nGOUSN/CQApgIkn1qIZRDUNKAwDdawFTWw5vdQAAAABJRU5ErkJggg=="),
}
UPLOAD_FILES = {"upload one.txt": b"First upload fixture.\n", "upload two.txt": b"Second upload fixture.\n"}
CAPTURE_PROBE = """
async function probeCapture() {
  try {
    const stream = await navigator.mediaDevices.getUserMedia({audio: true, video: true})
    stream.getTracks().forEach(track => track.stop())
    return 'granted'
  } catch (error) {
    return error.name
  }
}
"""
PAGE = """
<!doctype html><meta charset=utf-8><title>__TITLE__</title>
<button style="position:fixed;inset:0;width:100%;height:100%">Click fixture</button>
<script>
  document.querySelector('button').addEventListener('click', event => {
    if (event.isTrusted) fetch('/clicked', { method: 'POST' })
  })
  ;(async () => {
    let allowed = false
    try {
      if (window.__TAURI_INTERNALS__?.invoke) {
        await window.__TAURI_INTERNALS__.invoke('native_browser', { request: { kind: 'state' } })
        allowed = true
      }
    } catch {}
    const isolated = !allowed && !window.hydraBrowser && !window.hydraOpenExternal && !window.hydraTerminal && !window.hydraFiles
    fetch(isolated ? '/isolated' : '/privileged', { method: 'POST' })
  })()
</script>
"""
UPLOAD_PAGE = """
<!doctype html><meta charset=utf-8><title>Upload fixture</title>
<form action="/upload" method="post" enctype="multipart/form-data">
  <input hidden type="file" id="files" name="files" accept="text/plain" __MULTIPLE__>
  <label for="files" style="position:fixed;inset:0">Choose fixture files</label>
  <button hidden style="position:fixed;inset:0;width:100%;height:100%">Send fixture files</button>
</form>
<script>
  document.querySelector('label').addEventListener('click', event => {
    if (event.isTrusted) fetch('/upload-picker-click', { method: 'POST' })
  })
  document.querySelector('input').addEventListener('change', event => {
    if (event.target.files.length === 0) return
    document.querySelector('label').hidden = true
    document.querySelector('button').hidden = false
    document.title = 'Ready to upload fixture files'
  })
</script>
"""


class Fixture(ProfileAccountFixture):
    def do_GET(self):
        if self.path in TITLES:
            self.server.visits.append(self.path)
            if self.path == "/b":
                self.server.b_loads.append(self.headers.get("Cache-Control"))
            page = PAGE.replace("__TITLE__", TITLES[self.path])
            if self.path in ("/a", "/b", "/legacy-visit"):
                icon = "/legacy-icon.png" if self.path == "/legacy-visit" else f"/fixture-icon-{self.path[1:]}.png"
                page = page.replace("<button", f'<link rel="icon" href="{icon}"><button', 1)
            if self.path == "/a":
                page += """<script>
                  const dark = matchMedia('(prefers-color-scheme: dark)')
                  const report = () => fetch('/site-scheme?' + (dark.matches ? 'dark' : 'light'), {method:'POST'})
                  dark.addEventListener('change', report)
                  report()
                </script>"""
            elif self.path == "/downloads":
                page = page.replace("</button>", "</button><a href='/attachment' style='position:fixed;inset:0'>Download report</a>")
            self.reply(page, "text/html",
                       "fixture=rust-browser; Path=/; Max-Age=3600; HttpOnly; SameSite=Lax" if self.path == "/a" else None)
        elif self.path in ICONS:
            self.reply(ICONS[self.path], "image/png")
        elif self.path == "/legacy-icon.png":
            if self.headers.get("Accept") == "image/*":
                self.server.events.append("/legacy-icon-anonymous" if all(self.headers.get(header) is None
                    for header in ("Cookie", "Referer", "Authorization")) else "/legacy-icon-non-anonymous")
            self.send_response(302)
            self.send_header("Location", "/fixture-icon-b.png")
            self.end_headers()
        elif self.path == "/legacy-icon-request":
            self.reply(json.dumps([event == "/legacy-icon-anonymous" for event in self.server.events
                                   if event in ("/legacy-icon-anonymous", "/legacy-icon-non-anonymous")]),
                       "application/json")
        elif self.path == "/browser-b-loads":
            self.reply(json.dumps(self.server.b_loads), "application/json")
        elif self.path == "/tab-menu-a-count":
            self.reply(str(self.server.visits.count("/tab-menu-a")), "application/json")
        elif self.path in ("/site-menu-link", "/site-menu-image", "/site-menu-popup"):
            title = self.path.rsplit("-", 1)[1]
            content = {
                "link": '<a href="/site-menu-result">Follow in the context menu</a>',
                "image": '<img alt="Fixture image" src="/fixture-icon-a.png">',
                "popup": '<a href="/site-menu-result" target="_blank">Open the user-requested tab</a>',
            }[title]
            self.reply(f"""<!doctype html><title>Website menu {title}</title>
                <style>a,img{{position:fixed;inset:0;width:100%;height:100%}}</style>
                {content}
                <script>
                addEventListener('contextmenu', event => {{
                    if (event.isTrusted) fetch('/site-menu-context/{title}', {{method:'POST'}})
                }})
                if (location.pathname.endsWith('popup')) window.open('/site-menu-automatic', '_blank')
                </script>""", "text/html")
        elif self.path in ("/site-menu-result", "/site-menu-automatic"):
            self.server.visits.append(self.path)
            self.reply("""<!doctype html><title>Website menu destination</title>
                <script>fetch(window.opener ? '/site-menu-with-opener' : '/site-menu-without-opener', {method:'POST'})</script>""", "text/html")
        elif self.path == "/navigation-recovery":
            if "/navigation-ready" in self.server.events:
                self.reply("<!doctype html><title>Website recovered</title>", "text/html")
            else:
                self.close_connection = True
        elif self.path == "/site-menu-print":
            self.reply("""<!doctype html><title>Website print fixture</title>
                <style>.print-only { display:none } @media print { .print-only { display:block } }</style>
                <h1>Hydra website print fixture</h1>
                <p class="print-only">Printed media styles</p>
                <script>addEventListener('contextmenu', event => {
                    if (event.isTrusted) fetch('/site-menu-context/print', {method:'POST'})
                })</script>""", "text/html")
        elif self.path == "/site-menu-source":
            self.server.visits.append(self.path)
            self.reply("""<!doctype html><title>Website source fixture</title>
                <!-- Hydra source comment café -->
                <p>Rendered <strong>page</strong></p>
                <script>
                  fetch('/site-menu-context/source-script', {method:'POST'})
                  document.querySelector('p').textContent = 'Page updated by script'
                </script>""".encode("windows-1252"), "text/html; charset=windows-1252")
        elif self.path == "/site-menu-source-after":
            self.reply("""<!doctype html><title>Website after source</title>
                <script>
                  fetch('view-source:' + location.origin + '/site-menu-source').then(
                    () => fetch('/site-menu-context/source-visible', {method:'POST'}),
                    () => fetch('/site-menu-context/source-private', {method:'POST'})
                  )
                </script>""", "text/html")
        elif self.path == "/site-menu-source-count":
            self.reply(str(self.server.visits.count("/site-menu-source")))
        elif self.path == "/site-menu-inspect":
            self.reply("""<!doctype html><title>Website inspector fixture</title>
                <p id="target" style="position:fixed;inset:0;margin:0;display:grid;place-items:center">Inspect this element</p>""", "text/html")
        elif self.path in ("/site-menu-selection-container", "/site-menu-selection-container-keyboard"):
            frame_path = "/site-menu-selection-frame"
            title = "Website cross-origin selection fixture"
            if self.path.endswith("-keyboard"):
                frame_path += "-keyboard"
                title = "Website cross-origin selection keyboard fixture"
            self.reply(f"""<!doctype html><title>{title}</title>
                <iframe style="position:fixed;inset:0;width:100%;height:100%;border:0"></iframe>
                <script>
                const frame = document.querySelector('iframe');
                frame.onload = () => fetch('/site-menu-context/' + (frame.contentDocument === null
                    ? 'frame-selection-cross-origin' : 'frame-selection-same-origin'), {{method:'POST'}})
                frame.src = 'http://localhost:{self.server.server_port}{frame_path}'
                </script>""", "text/html")
        elif self.path in ("/site-menu-selection", "/site-menu-selection-frame", "/site-menu-selection-frame-keyboard"):
            embedded = self.path != "/site-menu-selection"
            scope = "frame-selection" if embedded else "selection"
            if self.path.endswith("-keyboard"):
                scope += "-keyboard"
            query = "Iframe riêng & Rust" if embedded else "Tiếng Việt & Rust + Tauri"
            self.reply(f"""<!doctype html><meta charset=utf-8><title>Website selection fixture</title>
                <style>body {{ display:grid; place-items:center; height:100vh; margin:0; font:18px sans-serif }}</style>
                <p>{escape(query)}</p>
                <script>
                const context = '/site-menu-context/{scope}';
                const handler = window.webkit?.messageHandlers?.hydraSelection;
                fetch(context + (handler === undefined ? '-private' : '-exposed'), {{method:'POST'}});
                addEventListener('click', event => {{
                    if (event.isTrusted) fetch(context + '-click', {{method:'POST'}})
                }}, {{once:true}})
                const selectionChanged = () => {{
                    if (getSelection().toString().trim() === {json.dumps(query)}) {{
                        document.removeEventListener('selectionchange', selectionChanged)
                        fetch(context + '-ready', {{method:'POST'}})
                    }}
                }}
                document.addEventListener('selectionchange', selectionChanged)
                </script>""", "text/html")
        elif self.path == "/site-menu-print-output":
            path = self.server.print_file
            self.reply(str(int(path.exists() and path.read_bytes().rstrip().endswith(b"%%EOF"))))
        elif self.path.startswith("/site-menu-context/") or self.path == "/site-menu-without-opener":
            self.reply(str(self.server.events.count(self.path)))
        elif self.path == "/attachment":
            self.server.visits.append(self.path)
            self.reply(REPORT, "application/octet-stream", attachment="report.txt")
        elif self.path == "/legacy-attachment":
            self.reply(LEGACY_REPORT, "application/octet-stream", attachment="legacy report.txt")
        elif self.path == "/edit-fixture":
            self.reply('''<!doctype html><title>Browser edit fixture</title>
              <input value="Browser text" style="position:fixed;inset:0;box-sizing:border-box;width:100%;height:100%">
              <script>
                const field = document.querySelector('input')
                field.onclick = event => {
                  if (!event.isTrusted) return
                  field.select()
                  fetch('/edit-focus', {method:'POST'})
                }
                field.oninput = event => {
                  if (field.value === '' && event.inputType?.startsWith('delete')) fetch('/edit-delete', {method:'POST'})
                }
              </script>''', "text/html")
        elif self.path in ("/edit-focus", "/edit-delete"):
            self.reply(str(self.server.events.count(self.path)))
        elif self.path == "/visit-start":
            self.send_response(302)
            self.send_header("Location", "/history")
            self.end_headers()
        elif self.path == "/visit-spa":
            self.reply('''<!doctype html><title>Browser SPA start</title>
              <script>addEventListener('load', async () => {
                await fetch('/visit-spa-ready')
                document.title = 'Browser SPA detail'
                setTimeout(() => history.pushState(null, '', '#detail'), 0)
              })</script>''', "text/html")
        elif self.path == "/visit-spa-ready":
            self.server.spa_ready.wait(15)
            self.reply("")
        elif self.path == "/restore":
            cookie = SimpleCookie(self.headers.get("Cookie", "")).get("fixture")
            restored = cookie is not None and cookie.value == "rust-browser"
            self.reply(PAGE.replace("__TITLE__", "Browser fixture cookie restored" if restored else "Browser fixture cookie missing"), "text/html")
        elif self.path == "/capture-requests":
            frame = f"http://localhost:{self.server.server_port}/capture-frame"
            self.reply(f'''<!doctype html><title>Capture fixture ready</title>
              <button style="position:fixed;inset:0;width:100%;height:100%">Request camera and microphone</button>
              <script>{CAPTURE_PROBE}
              document.querySelector('button').addEventListener('click', async event => {{
                if (!event.isTrusted) return
                document.title = 'Requesting top-level capture'
                const top = await probeCapture()
                document.title = `Capture ${{top}} / pending frame`
                const frame = document.createElement('iframe')
                frame.allow = 'camera; microphone'
                frame.src = {json.dumps(frame)}
                addEventListener('message', event => {{
                  if (event.source !== frame.contentWindow || event.origin !== new URL(frame.src).origin) return
                  document.title = `Capture ${{top}} / ${{event.data}}`
                }})
                document.body.append(frame)
              }})
            </script>''', "text/html")
        elif self.path == "/capture-frame":
            top = f"http://127.0.0.1:{self.server.server_port}"
            self.reply(f'''<!doctype html><script>{CAPTURE_PROBE}
              probeCapture().then(result => parent.postMessage(result, {json.dumps(top)}))
            </script>''', "text/html")
        elif self.path.startswith("/find-fixture?"):
            query = parse_qs(urlsplit(self.path).query)
            engine, = query["engine"]
            count = 1 if "alternate" in query else 3
            sections = "".join(f'<section>Find needle {index}</section>' for index in range(1, count + 1))
            self.server.find_positions[engine] = 1
            self.reply(f'''<!doctype html><title>{'Find alternate' if count == 1 else 'Find fixture'}</title>
              <style>body{{margin:0}} section{{box-sizing:border-box;height:1600px;padding:60px;font:22px sans-serif}}</style>
              {sections}<script>
              addEventListener('scroll', () => {{
                const position = 1 + Math.floor((scrollY + innerHeight / 2) / 1600)
                fetch({json.dumps('/find-position?engine=' + engine + '&position=')} + position, {{method:'POST'}})
              }})</script>''', "text/html")
        elif self.path.startswith("/find-position?"):
            engine, = parse_qs(urlsplit(self.path).query)["engine"]
            self.reply(str(self.server.find_positions.get(engine, 0)))
        elif self.path.startswith("/media-fixture?"):
            tab, = parse_qs(urlsplit(self.path).query)["tab"]
            assert tab in ("first", "second")
            self.reply(f'''<!doctype html><title>Media {tab}</title>
              <button style="position:fixed;inset:0;width:100%;height:100%">Focus the page</button>
              <script>
                const measure = () => fetch('/media-width?tab={tab}&width=' + innerWidth, {{method:'POST'}})
                addEventListener('resize', measure)
                measure()
                document.querySelector('button').onclick = async event => {{
                  if (!event.isTrusted) return
                  if (location.search.includes('&audio=1')) {{
                    const audio = window.fixtureAudio = new AudioContext()
                    const tone = audio.createOscillator()
                    const gain = audio.createGain()
                    gain.gain.value = 0.2
                    tone.connect(gain).connect(audio.destination)
                    tone.start()
                    await audio.resume()
                  }}
                  if (!location.search.includes('&engine=electron')) fetch('/media-click', {{method:'POST'}})
                }}
              </script>''', "text/html")
        elif self.path.startswith("/media-check?"):
            stage, = parse_qs(urlsplit(self.path).query)["stage"]
            self.reply(str(int(stage in self.server.media_checks)))
        elif self.path == "/media-width" or self.path == "/media-click":
            value = self.server.media_widths.get("first", 0) if self.path == "/media-width" else self.server.events.count("/media-click")
            self.reply(str(value))
        elif self.path.startswith("/data-probe?"):
            query = parse_qs(urlsplit(self.path).query)
            engine, = query["engine"]
            phase, = query["phase"]
            seed = phase.startswith("seed")
            has_cookie = seed or "data-fixture" in SimpleCookie(self.headers.get("Cookie", ""))
            page = f'''<!doctype html><title>Reading browser data</title>
              <script>(async () => {{
                if ({json.dumps(seed)}) localStorage.setItem('data-fixture', 'saved')
                const stored = localStorage.getItem('data-fixture') ?? 'empty'
                const cache = await (await fetch({json.dumps('/cache-entry?engine=' + engine)})).text()
                document.title = `Data {'cookie' if has_cookie else 'signed-out'}/${{stored}}/${{cache}}`
              }})()</script>'''
            self.reply(page, "text/html", "data-fixture=saved; Path=/; Max-Age=3600; HttpOnly" if seed else None)
        elif self.path in ("/cache-entry?engine=rust", "/cache-entry?engine=electron"):
            count = self.server.cache_reads.get(self.path, 0) + 1
            self.server.cache_reads[self.path] = count
            self.reply(str(count), cache="public, max-age=3600")
        elif self.path == "/clicked":
            self.reply(str(self.server.events.count("/clicked")))
        elif self.path == "/history-count":
            self.reply(str(self.server.visits.count("/history")))
        elif self.path == "/attachment-count":
            self.reply(str(self.server.visits.count("/attachment")))
        elif self.path in ("/uploads", "/uploads?single"):
            self.reply(UPLOAD_PAGE.replace("__MULTIPLE__", "multiple" if self.path == "/uploads" else ""), "text/html")
        elif self.path == "/upload-count":
            self.reply(str(len(self.server.uploads)))
        elif self.path == "/upload-picker-count":
            self.reply(str(self.server.events.count("/upload-picker-click")))
        else:
            super().do_GET()

    def do_POST(self):
        if self.path.startswith("/site-scheme?"):
            self.server.site_schemes.append(urlsplit(self.path).query)
            self.reply("")
            return
        if self.path.startswith("/media-width?"):
            query = parse_qs(urlsplit(self.path).query)
            self.server.media_widths[query["tab"][0]] = int(query["width"][0])
            self.reply("")
            return
        if self.path.startswith("/find-position?"):
            query = parse_qs(urlsplit(self.path).query)
            engine, = query["engine"]
            self.server.find_positions[engine] = int(query["position"][0])
            self.reply("")
            return
        if self.path == "/visit-spa-ready":
            self.server.spa_ready.set()
            self.reply("")
            return
        if self.path == "/upload":
            payload = self.rfile.read(int(self.headers["Content-Length"]))
            message = BytesParser(policy=policy.default).parsebytes(
                f"Content-Type: {self.headers['Content-Type']}\r\n\r\n".encode() + payload)
            self.server.uploads.append({part.get_filename(): part.get_payload(decode=True) for part in message.iter_parts()})
            self.reply("<!doctype html><title>Uploaded fixture files</title>", "text/html")
            return
        self.server.events.append(self.path)
        self.reply("")

    def reply(self, body, content_type="text/plain", cookie=None, attachment=None, cache="no-store"):
        result = body.encode() if isinstance(body, str) else body
        self.send_response(200)
        self.send_header("Access-Control-Allow-Origin", "*")
        self.send_header("Cache-Control", cache)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(result)))
        if cookie is not None:
            self.send_header("Set-Cookie", cookie)
        if attachment is not None:
            self.send_header("Content-Disposition", f'attachment; filename="{attachment}"')
        self.end_headers()
        self.wfile.write(result)

def legacy_env(root):
    inherited = ("PATH", "DISPLAY", "XAUTHORITY", "DBUS_SESSION_BUS_ADDRESS", "XDG_RUNTIME_DIR")
    return {**{name: os.environ[name] for name in inherited if name in os.environ},
            "HOME": str(root), "XDG_CONFIG_HOME": str(root / "electron-config"),
            "XDG_DATA_HOME": str(root / "electron-data"), "XDG_CACHE_HOME": str(root / "electron-cache")}


def run_legacy(root, profile, baseline, *args):
    run_command(["node", str(Path(__file__).with_name("seed-electron-download.mjs")),
                 baseline, str(profile), str(root), *args], check=True, timeout=60, env=legacy_env(root))


def run_legacy_bookmark(root, profile, baseline, page, phase, options=None):
    electron = Path(baseline) / "apps/desktop/node_modules/electron/dist/electron"
    run_command([str(electron), str(Path(__file__).with_name("electron-bookmark.cjs")),
                 baseline, str(profile), page, phase], check=True, timeout=35, env={**legacy_env(root), **(options or {})})


def seed_legacy(root, home, url, baseline, audio_options):
    profile = home / "desktop-electron"
    profile.mkdir()
    report = root / "legacy report.txt"
    store = profile / "browser-management.json"
    preferences = profile / "Partitions/hydra-controlled-browser/Preferences"
    page = url.rsplit("/", 1)[0] + "/legacy-visit"
    if baseline:
        run_legacy(root, profile, baseline, url)
        run_legacy_bookmark(root, profile, baseline, page, "seed")
        run_legacy_bookmark(root, profile, baseline, media_url(url), "zoom-seed", audio_options)
        run_legacy_bookmark(root, profile, baseline, page, "rollback-sign-in")
    else:
        report.write_text(LEGACY_REPORT)
        store.write_text(json.dumps({"downloads": [{"id": "legacy-report", "url": url, "filename": report.name,
                                                     "path": str(report), "state": "completed",
                                                     "startedAt": "2025-01-01T00:00:00.000Z"}],
                                     "history": [{"id": "legacy-visit", "url": page, "title": "Electron legacy visit",
                                                  "visitedAt": "2025-01-01T00:00:00.000Z"}],
                                     "bookmarks": [{"id": "legacy-bookmark", "url": page, "title": "Electron legacy visit",
                                                    "favicon": url.rsplit("/", 1)[0] + "/legacy-icon.png",
                                                    "createdAt": "2025-01-01T00:00:00.000Z"}]}))
        preferences.parent.mkdir(parents=True)
        preferences.write_text(json.dumps({"partition": {"per_host_zoom_levels": {"fixture": {"localhost": 0.5227586988632231}}}}))
    assert report.read_text() == LEGACY_REPORT
    return store, store.read_bytes(), report, preferences, preferences.read_bytes()


def media_url(url):
    return url.replace("127.0.0.1", "localhost", 1).rsplit("/", 1)[0] + "/media-fixture?tab=first"


def private_audio(root, runtime, processes, wait_for):
    options = {"PIPEWIRE_RUNTIME_DIR": str(runtime), "PULSE_SERVER": f"unix:{runtime}/pulse/native",
               "PULSE_SINK": "hydra_fixture", "HYDRA_DESKTOP_BROWSER_AUDIO": "1"}
    environment = {**legacy_env(root), **options}
    with (root / "audio.log").open("wb") as log:
        for daemon, socket in [("pipewire", "pipewire-0"), ("pipewire-pulse", "pulse/native")]:
            processes.append(Popen([daemon], env=environment, stdout=log, stderr=log))
            wait_for(daemon + " fixture socket", (runtime / socket).is_socket)
        processes.append(Popen(["wireplumber", "--profile", "policy"], env=environment, stdout=log, stderr=log))
    run_command(["pactl", "load-module", "module-null-sink", "sink_name=hydra_fixture"], env=environment,
                check=True, timeout=5, stdout=DEVNULL)
    return options


def measure_audio(stage, options):
    try:
        result = run_command(["parec", "--raw", "--format=s16le", "--rate=8000", "--channels=1", "--latency-msec=40",
                              "--device=hydra_fixture.monitor"], env={**os.environ, **options}, stdout=PIPE, timeout=1.25)
        raise AssertionError(f"audio monitor exited early with status {result.returncode}")
    except TimeoutExpired as error:
        samples = array("h", (error.stdout or b"")[-6400:])
    assert len(samples) >= 2048, (stage, "monitor returned too few samples", len(samples))
    peak = max(map(abs, samples))
    assert peak < 20 if stage == "audio-mute" else peak > 100, (stage, "audio peak", peak)
    print(f"Isolated Browser audio monitor {stage}: peak {peak}", flush=True)


if __name__ == "__main__":
    arguments = sys.argv[1:]
    if arguments in ([], ["--wayland"]):
        backend = "wayland" if arguments else "x11"
        os.execvp("dbus-run-session", ["dbus-run-session", "--", "xvfb-run", "-a", "-s",
                                      "-screen 0 1520x1024x24", sys.executable, "-B", __file__, "--private-" + backend])
    assert arguments in (["--private-x11"], ["--private-wayland"])
    from hotkeys import X11, run, start_compositor, wait_for

    with ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server, tempfile.TemporaryDirectory(prefix="hydra-browser-") as directory:
        root = Path(directory)
        gtk = root / "config" / "gtk-3.0"
        gtk.mkdir(parents=True)
        (gtk / "settings.ini").write_text("[Settings]\ngtk-application-prefer-dark-theme=true\n")
        home = root / "home"
        home.mkdir()
        downloads = root / "downloads"
        downloads.mkdir()
        (downloads / "report.txt").write_text("Keep the original.\n")
        outside = root / "outside.txt"
        outside.write_text("Keep the symlink target.\n")
        (downloads / "report (1).txt").symlink_to(outside)
        automatic = root / "automatic downloads"
        automatic.mkdir()
        (automatic / "report.txt").write_text("Keep the automatic original.\n")
        missing = root / "missing.txt"
        (automatic / "report (1).txt").symlink_to(missing)
        (automatic / "report (2).txt").write_text("Keep the numbered original.\n")
        (home / "settings.yaml").write_text(
            f"browser-electron:\n  webDestination: system\n  localDestination: system\n  askWhereToSave: true\n"
            f"  downloadDirectory: {downloads}\n  downloadPolicy: allow\n"
            "  browserPermissions: {browsing: block, downloads: block, uploads: ask}\n")
        bin_dir = root / "bin"
        bin_dir.mkdir()
        external_log = root / "external.log"
        opener = bin_dir / "xdg-open"
        opener.write_text('#!/bin/sh\nprintf "%s\\n" "$@" >> "$HYDRA_DESKTOP_BROWSER_EXTERNAL_LOG"\n')
        opener.chmod(0o700)
        runtime = root / "runtime"
        runtime.mkdir(mode=0o700)
        uploads = root / "uploads"
        uploads.mkdir()
        for name, content in UPLOAD_FILES.items():
            (uploads / name).write_bytes(content)
        wayland = arguments == ["--private-wayland"]
        os.environ.update({"XDG_RUNTIME_DIR": str(runtime), "WAYLAND_DISPLAY": "hydra-browser" if wayland else ""})
        server.visits = []
        server.b_loads = []
        server.events = []
        server.uploads = []
        server.cache_reads = {}
        server.find_positions = {}
        server.site_schemes = []
        server.media_widths = {}
        server.media_checks = set()
        server.spa_ready = Event()
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        pointer = X11()
        compositor = None
        audio_daemons = []
        try:
            if wayland:
                compositor = start_compositor()
                wait_for("nested KWin display", (runtime / "hydra-browser").is_socket)
            fixture = f"http://127.0.0.1:{server.server_port}"
            baseline = os.environ.get("HYDRA_TEST_ELECTRON_BASELINE")
            audio = os.environ.get("HYDRA_TEST_BROWSER_AUDIO") == "1"
            audio_options = private_audio(root, runtime, audio_daemons, wait_for) if audio else {}
            legacy_store, legacy_bytes, legacy_report, preferences, preference_bytes = seed_legacy(
                root, home, fixture + "/legacy-attachment", baseline, audio_options)
            server.media_widths.clear()
            title = "KDE Wayland Compositor" if wayland else "Hydra Harness"
            options = {
                "GDK_BACKEND": "wayland" if wayland else "x11",
                # The nested compositor can forward editable-field shortcuts via the host input method without modifiers.
                "GTK_IM_MODULE": "gtk-im-context-simple",
                "NO_AT_BRIDGE": "1",
                "DEEPSEEK_API_KEY": "",
                "PATH": str(bin_dir) + os.pathsep + os.environ["PATH"],
                "HYDRA_DESKTOP_BROWSER_EXTERNAL_LOG": str(external_log),
                "HYDRA_DESKTOP_BROWSER_FIXTURE": fixture,
                "HYDRA_DESKTOP_BROWSER_REOPEN": "",
                "HYDRA_DESKTOP_DOWNLOAD_FOLDER_FIXTURE": str(automatic),
                "HYDRA_DESKTOP_UPLOAD_DIRECTORY_FIXTURE": str(uploads),
                **audio_options,
            }
            zoom_keys = {"zoom-in": "equal", "zoom-out": "minus", "zoom-reset": "0", "window-in": "equal", "window-reset": "0"}
            audio_stages = ["audio-play", "audio-mute", "audio-unmute"] if audio else []
            browser_keys = {
                "address-key": ("Control_L", "l"), "new-tab-key": ("Control_L", "t"),
                "next-tab-key": ("Control_L", "Tab"), "previous-tab-key": ("Control_L", "Shift_L", "Tab"),
                "first-tab-key": ("Control_L", "1"), "second-tab-key": ("Control_L", "2"),
                "reload-key": ("Control_L", "r"), "f5-key": ("F5",),
                "hard-reload-key": ("Control_L", "Shift_L", "r"), "hard-f5-key": ("Shift_L", "F5"),
                "close-tab-key": ("Control_L", "w"),
                "tab-menu-key": ("Shift_L", "F10"), "tab-menu-escape": ("Escape",),
                "paste-address-key": ("Control_L", "v"),
                "select-text-key": ("Control_L", "a"),
                "website-menu-key": ("Shift_L", "F10"),
                "inspector-key": ("F12",),
            }

            def pulse(stage):
                if stage == "bookmark-key":
                    pointer.press_in_window(("Control_L", "d"), title)
                elif stage == "find-key":
                    pointer.press_in_window(("Control_L", "f"), title)
                elif stage.startswith("edit-delete:"):
                    pointer.menu(stage.split(":", 1)[1], 5, title)
                elif stage.startswith("inspector-focus:"):
                    pointer.click("click:" + stage.split(":", 1)[1], title)
                    server.events.append("/site-menu-context/inspector-focus")
                elif stage == "inspector-close-key":
                    if wayland:
                        pointer.press(("F12",))
                    else:
                        pointer.press_in_window(("F12",), "Web Inspector")
                elif stage in zoom_keys:
                    pointer.press_in_window(("Control_L", zoom_keys[stage]), title)
                elif stage in browser_keys:
                    pointer.press_in_window(browser_keys[stage], title)
                elif stage.startswith("tab-context:"):
                    pointer.click("click:" + stage.split(":", 1)[1], title, button=3)
                elif stage.startswith("page-context:"):
                    pointer.click("click:" + stage.split(":", 1)[1], title, button=3)
                elif stage == "website-menu-select":
                    pointer.press(("Home",))
                    pointer.press(("Return",))
                elif stage.startswith("website-menu-item:"):
                    index = stage.split(":", 1)[1]
                    assert index.isdecimal(), "WebKit did not offer the requested menu action"
                    pointer.press(("Home",))
                    for _ in range(int(index)):
                        pointer.press(("Down",))
                    pointer.press(("Return",))
                elif stage in audio_stages:
                    measure_audio(stage, options)
                    server.media_checks.add(stage)
                elif stage == "mock-capture-denied":
                    return
                else:
                    pointer.click(stage, title)

            stages = ["click"] * 3 + ["bookmark-key"] * 2 + ["click", "address-key", "click", "find-key"]
            stages += ["click", "zoom-in", "click", "zoom-out", "zoom-reset", "click", "window-in", "window-reset", *audio_stages]
            stages += ["click", "click", "edit-delete"]
            stages += ["click"] * 14
            stages += ["new-tab-key", "new-tab-key", "first-tab-key", "previous-tab-key", "next-tab-key",
                       "second-tab-key", "next-tab-key", "close-tab-key", "reload-key", "f5-key",
                       "hard-reload-key", "hard-f5-key", "click", "close-tab-key", "close-tab-key"]
            run(root, "browser", pulse, stages, options)
            assert set(server.site_schemes) == {"dark"}, server.site_schemes
            print("Rust Browser tabs and address controls followed Dark, Light and System. The open page kept the system scheme.", flush=True)
            assert external_log.read_text().splitlines() == [
                "https://example.test/web-link", options["HYDRA_DESKTOP_BROWSER_FIXTURE"] + "/external-local",
                str(legacy_report),
                str(automatic / "report (3).txt"),
                "https://auth.openai.com/codex/device", "https://gemini.google.com/app",
            ]
            assert server.events.count("/clicked") == 2, server.events
            assert server.events.count("/isolated") >= 3 and "/privileged" not in server.events, server.events
            assert "/a" in server.visits and "/b" in server.visits and server.visits.count("/history") >= 2, server.visits
            assert len(server.b_loads) == 5, server.b_loads
            bypassed = ["no-cache" in (header or "").lower() for header in server.b_loads]
            assert bypassed == [False, False, False, True, True], server.b_loads
            print(f"Rust Browser page requests for navigation, reload and bypass: {server.b_loads}", flush=True)
            assert server.visits.count("/attachment") == 5, server.visits
            assert server.events.count("/upload-picker-click") == 6, server.events
            assert server.uploads == [{"upload one.txt": UPLOAD_FILES["upload one.txt"]}, UPLOAD_FILES], server.uploads
            assert sorted(path.name for path in downloads.iterdir()) == ["report (1).txt", "report (2).txt", "report.txt"]
            assert (downloads / "report (2).txt").read_text() == REPORT
            assert (downloads / "report.txt").read_text() == "Keep the original.\n"
            assert (downloads / "report (1).txt").is_symlink() and outside.read_text() == "Keep the symlink target.\n"
            assert sorted(path.name for path in automatic.iterdir()) == ["report (1).txt", "report (2).txt", "report (3).txt", "report.txt"]
            assert (automatic / "report (3).txt").read_text() == REPORT
            assert (automatic / "report (2).txt").read_text() == "Keep the numbered original.\n"
            assert (automatic / "report.txt").read_text() == "Keep the automatic original.\n"
            assert (automatic / "report (1).txt").is_symlink() and not missing.exists()
            saved_settings = (home / "settings.yaml").read_bytes()
            run(root, "browser", pulse, ["new-tab-key", "click", "mock-capture-denied", "mock-capture-denied"],
                {**options, "HYDRA_DESKTOP_BROWSER_REOPEN": "1"})
            print("Rust rejected mock camera and microphone requests in the page and its cross-origin frame", flush=True)
            assert (home / "settings.yaml").read_bytes() == saved_settings
            history, = (root / "data").rglob("downloads.json")
            assert json.loads(history.read_text()) == {"entries": [], "electronImported": True}
            visits, = (root / "data").rglob("visits.json")
            assert json.loads(visits.read_text()) == {"entries": [], "electronImported": True}
            bookmarks, = (root / "data").rglob("bookmarks.json")
            assert json.loads(bookmarks.read_text()) == {"entries": [], "electronImported": True}
            assert legacy_store.read_bytes() == legacy_bytes
            assert preferences.read_bytes() == preference_bytes
            assert legacy_report.read_text() == LEGACY_REPORT
            assert (downloads / "report (2).txt").read_text() == REPORT
            assert (automatic / "report (3).txt").read_text() == REPORT
            assert (automatic / "legacy report.txt").read_text() == LEGACY_REPORT
            assert server.cache_reads.get("/cache-entry?engine=rust") == 3, server.cache_reads
            menu_root = root / "tab-menu"
            (menu_root / "home").mkdir(parents=True)
            image_downloads = menu_root / "downloads"
            image_downloads.mkdir()
            server.print_file = menu_root / "website.pdf"
            (menu_root / "home" / "settings.yaml").write_text(
                f"browser-electron:\n  downloadDirectory: {image_downloads}\n  askWhereToSave: true\n"
                "  browserPermissions: {browsing: block, downloads: block, uploads: ask}\n")
            menu_stages = ["inspector-focus", "inspector-key", "inspector-close-key", "address-key", "inspector-key"]
            menu_stages += ["inspector-close-key", "page-context", "website-menu-item"]
            menu_stages += ["click", "tab-menu-key", "tab-menu-escape"]
            menu_stages += ["tab-context", "click"] * 7 + ["tab-context", "close-tab-key"]
            menu_stages += ["page-context", "website-menu-select", "close-tab-key",
                            "page-context", "website-menu-item", "address-key", "paste-address-key"] * 2
            menu_stages += ["page-context", "website-menu-item"] * 2 + ["click"]
            menu_stages += ["page-context", "website-menu-item"] * 2
            menu_stages += ["click", "select-text-key", "page-context", "website-menu-item"] * 2
            menu_stages += ["click", "select-text-key", "website-menu-key", "website-menu-item"]
            menu_stages += ["page-context", "website-menu-item"]
            run(menu_root, "browser", pulse, menu_stages, {
                **options, "HYDRA_DESKTOP_BROWSER_TAB_MENU": "1", "GTK_PRINT_BACKENDS": "file",
                "HYDRA_DESKTOP_PRINT_FIXTURE": str(server.print_file),
            })
            assert server.visits.count("/site-menu-result") == 2 and "/site-menu-automatic" not in server.visits
            assert server.events.count("/site-menu-without-opener") == 2 and "/site-menu-with-opener" not in server.events
            assert server.visits.count("/site-menu-source") == 1
            assert server.events.count("/site-menu-context/source-script") == 1
            assert list(image_downloads.iterdir()) == [image_downloads / "fixture-icon-a.png"]
            assert (image_downloads / "fixture-icon-a.png").read_bytes() == ICONS["/fixture-icon-a.png"]
            printed = run_command(["pdftotext", str(server.print_file), "-"], check=True, capture_output=True, text=True)
            printed_text = normalize("NFKC", printed.stdout)
            assert "Hydra website print fixture" in printed_text and "Printed media styles" in printed_text, printed_text
            if baseline:
                run_legacy_bookmark(root, legacy_store.parent, baseline, fixture, "rollback-account")
                print("The signed-in Electron Browser profile survived Rust Browser Clear all", flush=True)
                run_legacy(root, legacy_store.parent, baseline, "--check-clear", fixture)
                run_legacy_bookmark(root, legacy_store.parent, baseline, fixture + "/legacy-visit", "reopen")
                run_legacy_bookmark(root, legacy_store.parent, baseline, media_url(fixture + "/legacy-attachment"), "zoom-reopen")
                find_profile = root / "electron-find-profile"
                find_profile.mkdir()
                run_legacy_bookmark(root, find_profile, baseline, fixture + "/find-fixture?engine=electron", "find")
                appearance_profile = root / "electron-appearance-profile"
                appearance_profile.mkdir()
                run_legacy_bookmark(root, appearance_profile, baseline, fixture + "/a", "appearance")
                media_profile = root / "electron-media-permissions-profile"
                media_profile.mkdir()
                run_legacy_bookmark(root, media_profile, baseline, fixture + "/a", "media-permissions")
                keyboard_profile = root / "electron-keyboard-profile"
                keyboard_profile.mkdir()
                run_legacy_bookmark(root, keyboard_profile, baseline, fixture + "/b", "keyboard")
                menu_profile = root / "electron-tab-menu-profile"
                menu_profile.mkdir()
                run_legacy_bookmark(root, menu_profile, baseline, fixture + "/tab-menu-a", "tab-menu")
                website_menu_profile = root / "electron-website-menu-profile"
                website_menu_profile.mkdir()
                run_legacy_bookmark(root, website_menu_profile, baseline, fixture + "/site-menu-link", "website-menu")
                assert server.cache_reads.get("/cache-entry?engine=electron") == 3, server.cache_reads
                print("Electron reopened its original visit and download", flush=True)
                print("Electron and Rust agreed on cache-only, site-only, and clear-all behavior", flush=True)
                print("Rust imported an Electron bookmark and left the original in Electron", flush=True)
                print("Both browser engines found the text and moved between matches. Rust wrapped at page boundaries", flush=True)
            print("Rust saved browsing history survived restart and cleared independently of downloads", flush=True)
            print("Rust imported and restored page zoom by host, kept window zoom separate, and muted tabs independently", flush=True)
        except AssertionError:
            print("Browser fixture requests", server.visits, server.events, flush=True)
            print("Browser reload requests", server.b_loads, flush=True)
            print("Browser fixture cache and find positions", server.cache_reads, server.find_positions, flush=True)
            raise
        finally:
            for daemon in reversed(audio_daemons):
                if daemon.poll() is None:
                    daemon.terminate()
                    try:
                        daemon.wait(timeout=5)
                    except TimeoutExpired:
                        daemon.kill()
                        daemon.wait()
            pointer.close()
            if compositor is not None and compositor.poll() is None:
                compositor.terminate()
                try:
                    compositor.wait(timeout=5)
                except TimeoutExpired:
                    compositor.kill()
                    compositor.wait()
            server.shutdown()
            thread.join()
