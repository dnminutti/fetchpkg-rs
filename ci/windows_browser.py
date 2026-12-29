"""Drives the built-in Windows browser against a local copy of the site.

Usage: python windows_browser.py path/to/fetchpkg-gui.exe [screenshot.png]

The hosts file must point www.prosperopatches.com to 127.0.0.1, as the CI workflow does, so nothing
reaches the internet site and the program needs no test hooks. The program runs with --ignore-ssl
because the certificate is self-signed.
"""

import ctypes
import http.server
import os
import queue
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time
from urllib.parse import parse_qs, urlsplit

HOST = "www.prosperopatches.com"
INFO = "https://sgst.prod.dl.playstation.net/sgst/prod/00/PPSA00001/app/info/1/f_ab/"
JSON, BLANK, SC = INFO + "DEMO-A.json", INFO + "DEMO-B.json", INFO + "DEMO-C_sc.pkg"
PIECE = INFO.replace("/info/", "/pkg/") + "DEMO-A_0.pkg"
PICKED = [INFO + "DEMO-D.json", INFO + "DEMO-E.json?a=1&b=2"]

SEARCH, COLLECT = 103, 104  # Button identifiers in src/browser/windows.rs.
WM_SETTEXT, WM_GETTEXT, WM_COMMAND, WM_CLOSE = 0x000C, 0x000D, 0x0111, 0x0010

HOME_PAGE = f"""<!doctype html><title>Demo</title><h1>Demo home page</h1>
<input placeholder="Search title name or title ID" oninput="fetch('/typed?q=' + encodeURIComponent(this.value))">
<p><a id=json href="{JSON}">JSON</a> <a id=blank target=_blank href="{BLANK}">New window</a>
<a id=sc href="{SC}">SC</a> <a id=piece href="{PIECE}">Piece</a> <a id=file href="/other.zip">Other file</a>"""

GAME_PAGE = f"""<!doctype html><title>Game</title><h1>Demo game page</h1>
<p><a href="{PICKED[0]}">Update</a><p><a href="{PICKED[1]}">DLC</a><p><a href="{PIECE}">Piece</a>
<script>
  // Accepts the overlay of "Find download links" as a person would.
  const timer = setInterval(() => {{
    const overlay = document.getElementById('fetchpkg-overlay');
    if (!overlay) return;
    clearInterval(timer);
    const checks = [...overlay.querySelectorAll('input')];
    fetch('/overlay?count=' + checks.length);
    setTimeout(() => {{
      checks.forEach(check => check.click());
      [...overlay.querySelectorAll('button')].find(b => b.textContent === 'Add selected').click();
    }}, 1500);
  }}, 100);
</script>"""

requests = queue.Queue()
links = queue.Queue()
click = queue.Queue()  # Identifiers of the links that the home page must click.

CLICKER = """<script>
  (async () => { for (;;) {
    const id = await (await fetch('/next')).text();
    if (id) document.getElementById(id).click();
    await new Promise(done => setTimeout(done, 200));
  } })();
</script>"""


class Site(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        url = urlsplit(self.path)
        kind, body, extra = "text/html", "", {}
        if url.path == "/":
            body = HOME_PAGE + CLICKER
        elif url.path == "/next":
            try:
                body = click.get_nowait()
            except queue.Empty:
                pass
        elif url.path == "/other.zip":
            kind, body = "application/zip", "not a package"
            extra = {"Content-Disposition": "attachment; filename=other.zip"}
        elif url.path.startswith("/PPSA"):
            body = GAME_PAGE
        if url.path != "/next":
            requests.put((url.path, parse_qs(url.query)))
        data = body.encode()
        self.send_response(200)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-store")
        for name, value in extra.items():
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *_):
        pass


def wait_request(path, check=lambda query: True, seconds=30):
    end = time.monotonic() + seconds
    seen = []
    while (left := end - time.monotonic()) > 0:
        try:
            request = requests.get(timeout=left)
        except queue.Empty:
            break
        if request[0] == path and check(request[1]):
            return request[1]
        seen.append(request)
    raise AssertionError(f"{path} was not requested; saw {seen}")


def expect_links(*expected):
    received = [links.get(timeout=20) for _ in expected]
    assert received == list(expected), f"expected {expected}, received {received}"


def step(name):
    print("ok:", name, flush=True)


def main():
    program = os.path.abspath(sys.argv[1])
    assert socket.gethostbyname(HOST) == "127.0.0.1", f"{HOST} must point to 127.0.0.1 in the hosts file"
    folder = tempfile.mkdtemp()
    certificate, key = os.path.join(folder, "cert.pem"), os.path.join(folder, "key.pem")
    subprocess.run(
        ["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", f"/CN={HOST}",
         "-keyout", key, "-out", certificate],
        check=True, capture_output=True,
    )
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 443), Site)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(certificate, key)
    server.socket = context.wrap_socket(server.socket, server_side=True, do_handshake_on_connect=False)
    threading.Thread(target=server.serve_forever, daemon=True).start()

    process = subprocess.Popen(
        [program, "--browser", "--ignore-ssl"], stdout=subprocess.PIPE, text=True
    )
    threading.Thread(target=lambda: [links.put(line.strip()) for line in process.stdout], daemon=True).start()

    user32 = ctypes.windll.user32
    user32.FindWindowW.restype = user32.FindWindowExW.restype = ctypes.c_void_p
    user32.FindWindowExW.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_wchar_p, ctypes.c_wchar_p]
    user32.SendMessageW.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_size_t, ctypes.c_void_p]
    user32.PostMessageW.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_size_t, ctypes.c_ssize_t]

    def screenshot():
        if len(sys.argv) > 2:
            from PIL import ImageGrab

            ImageGrab.grab().save(sys.argv[2])

    try:
        wait_request("/", seconds=90)
        step("the home page loads")
        window = user32.FindWindowW("FetchPkgBrowser", None)
        entry = user32.FindWindowExW(window, None, "Edit", None)
        label = user32.FindWindowExW(window, None, "Static", None)
        assert window and entry and label, "the window or its controls were not found"

        def wait_status(text):
            buffer = ctypes.create_unicode_buffer(600)
            for _ in range(100):
                user32.SendMessageW(label, WM_GETTEXT, 600, ctypes.cast(buffer, ctypes.c_void_p))
                if text in buffer.value:
                    return
                time.sleep(0.2)
            raise AssertionError(f"the status is {buffer.value!r}, not {text!r}")

        def search(text):
            value = ctypes.create_unicode_buffer(text)
            user32.SendMessageW(entry, WM_SETTEXT, 0, ctypes.cast(value, ctypes.c_void_p))
            user32.PostMessageW(window, WM_COMMAND, SEARCH, 0)

        for name, url in [("json", JSON), ("blank", BLANK), ("sc", SC)]:
            click.put(name)
            expect_links(url)
            step(f"a {name} link is sent to the queue")
        wait_status("DEMO-C")
        click.put("piece")
        wait_status("only a piece")
        step("a single piece is rejected")
        click.put("file")
        wait_status("Only Sony packages")
        step("other downloads are blocked")

        search("Demo Game")
        wait_request("/typed", lambda query: query.get("q") == ["Demo Game"])
        step("a name is typed into the search box of the open home page")
        search("ppsa00001")
        wait_request("/PPSA00001")
        step("a title ID opens its page")
        time.sleep(2)
        user32.PostMessageW(window, WM_COMMAND, COLLECT, 0)
        assert wait_request("/overlay")["count"] == ["2"], "the picker must list two links"
        time.sleep(0.7)
        screenshot()
        expect_links(*PICKED)
        step("the picker sends the chosen links")
        search("Other Name")
        wait_request("/")
        wait_request("/typed", lambda query: query.get("q") == ["Other Name"])
        step("a name search from another page returns to the home page first")

        user32.PostMessageW(window, WM_CLOSE, 0, 0)
        assert process.wait(20) == 0, f"exit status {process.returncode}"
        assert links.empty(), f"unexpected link: {links.get()}"
        step("the window closes cleanly")
    except BaseException:
        screenshot()
        raise
    finally:
        if process.poll() is None:
            process.kill()


main()
