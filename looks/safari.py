"""What Safari itself says about the first page: text, sizes, load times, and its own picture."""
import base64, json, subprocess, time, urllib.error, urllib.request
PAGE = "http://127.0.0.1:8730/"
driver = subprocess.Popen(["safaridriver", "-p", "4444"])
def call(method, path, body=None):
    data = json.dumps(body).encode() if body is not None else None
    request = urllib.request.Request("http://127.0.0.1:4444" + path, data, {"Content-Type": "application/json"}, method=method)
    try:
        with urllib.request.urlopen(request, timeout=120) as answer:
            return json.load(answer)["value"]
    except urllib.error.HTTPError as error:
        print("safaridriver says:", error.read().decode(errors="replace")[:600], flush=True)
        raise
try:
    time.sleep(3)
    session = call("POST", "/session", {"capabilities": {"alwaysMatch": {"browserName": "safari"}}})["sessionId"]
    base = f"/session/{session}"
    start = time.time()
    call("POST", base + "/url", {"url": PAGE})
    print("navigated in", round(time.time() - start, 2), "s")
    for wait in (0, 3, 12):
        time.sleep(wait)
        print(json.dumps(call("POST", base + "/execute/sync", {"args": [], "script": """
          const n = performance.getEntriesByType('navigation')[0] || {};
          return {url: location.href, ready: document.readyState, visible: document.visibilityState,
            text: document.body.innerText.slice(0, 900), height: document.documentElement.scrollHeight,
            color: getComputedStyle(document.body).color, sheets: document.styleSheets.length,
            loaded: n.loadEventEnd, dom: n.domContentLoadedEventEnd,
            files: performance.getEntriesByType('resource').map(r => [r.name, Math.round(r.startTime), Math.round(r.duration)]).slice(0, 25)};"""}), indent=1))
    open("shots/safari-driver.png", "wb").write(base64.b64decode(call("GET", base + "/screenshot")))
    subprocess.run(["screencapture", "-x", "shots/safari-driver-screen.png"])
    call("DELETE", base)
finally:
    driver.terminate()
