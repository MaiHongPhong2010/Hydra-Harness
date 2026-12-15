"""Serve a disposable signed-in Browser account on a loopback test server."""
from http.cookies import SimpleCookie
from http.server import BaseHTTPRequestHandler


class ProfileAccountFixture(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/profile/sign-in":
            body = """<!doctype html><title>Fixture account signed in</title>
              <script>localStorage.setItem('fixture-account', 'saved')</script>"""
            cookie = "profile_fixture=signed-in; Path=/profile/; Max-Age=86400; HttpOnly; SameSite=Lax"
        elif self.path == "/profile/account":
            saved = SimpleCookie(self.headers.get("Cookie", "")).get("profile_fixture")
            state = "signed in" if saved is not None and saved.value == "signed-in" else "signed out"
            body = f"""<!doctype html><title>Fixture account</title><script>
              document.title = 'Fixture account {state} / ' + (localStorage.getItem('fixture-account') || 'empty')
            </script>"""
            cookie = None
        else:
            self.send_error(404)
            return

        payload = body.encode()
        self.send_response(200)
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(payload)))
        if cookie is not None:
            self.send_header("Set-Cookie", cookie)
        self.end_headers()
        self.wfile.write(payload)

    def log_message(self, *args):
        pass
