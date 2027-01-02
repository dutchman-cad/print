"""Fill in the add-printer form in a real browser, against a stand-in OctoPrint."""
import json, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from selenium import webdriver
from selenium.webdriver.common.by import By
from selenium.webdriver.support.ui import Select

KEY = "stand-in-key"
sent = []


class Stand(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_POST(self):
        sent.append(self.path); self.send_response(500); self.end_headers()
    def do_GET(self):
        good = self.headers.get("X-Api-Key") == KEY or KEY in (self.headers.get("Authorization") or "")
        path = self.path.split("?")[0]
        reply = {
            "/api/version": {"api": "0.1", "server": "1.10.0", "text": "OctoPrint 1.10.0"},
            "/api/connection": {"current": {"state": "Operational", "port": "/dev/ttyUSB0", "baudrate": 115200, "printerProfile": "_default"}, "options": {}},
            "/api/job": {"state": "Operational", "job": {"file": {"name": None}}, "progress": {"completion": None, "printTime": None, "printTimeLeft": None}},
            "/api/printer": {"state": {"text": "Operational", "flags": {"operational": True, "ready": True, "printing": False, "paused": False, "pausing": False, "cancelling": False, "error": False, "closedOrError": False}}, "temperature": {"tool0": {"actual": 21.0, "target": 0.0}, "bed": {"actual": 21.0, "target": 0.0}}},
            "/api/printerprofiles": {"profiles": {"_default": {"id": "_default", "current": True, "default": True, "extruder": {"count": 1, "nozzleDiameter": 0.4}}}},
            "/api/files": {"files": []},
        }.get(path)
        code = 403 if not good else 200 if reply is not None else 404
        body = json.dumps(reply if code == 200 else {"error": "no"}).encode()
        self.send_response(code); self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body)


stand = ThreadingHTTPServer(("127.0.0.1", 5055), Stand)
threading.Thread(target=stand.serve_forever, daemon=True).start()
if sys.argv[1:] == ["stand"]:  # only the stand-in printer
    threading.Event().wait()
options = webdriver.ChromeOptions()
for a in ("--headless=new", "--no-sandbox", "--window-size=1280,800"): options.add_argument(a)
browser = webdriver.Chrome(options=options)


def dark(on):
    browser.execute_cdp_cmd("Emulation.setEmulatedMedia", {"features": [{"name": "prefers-color-scheme", "value": "dark" if on else "light"}]})


def shot(name):
    for mode in ("light", "dark"):
        dark(mode == "dark"); time.sleep(0.4); browser.save_screenshot(f"shots/{name}-{mode}.png")


def press(text):
    b = next(b for b in browser.find_elements(By.TAG_NAME, "button") if b.text == text)
    browser.execute_script("arguments[0].scrollIntoView({block:'center'})", b); b.click()


def result(before):
    for _ in range(60):
        now = browser.find_element(By.ID, "printer-result").text
        if now and now != before and not now.startswith(("Checking", "Starting")):
            beside = [p.text for p in browser.find_elements(By.CSS_SELECTOR, ".problem") if p.is_displayed()]
            return " | ".join([now, *beside])
        time.sleep(0.5)
    return f"(no change) {before}"


def put(name, value):
    e = browser.find_element(By.ID, f"printer-{name}"); e.clear(); e.send_keys(value)


browser.get("http://127.0.0.1:8730/"); time.sleep(3); shot("page-1-first")
press("Add a printer"); time.sleep(0.5); shot("page-2-form-closed")
press("Enter it myself"); time.sleep(1); shot("page-3-form-prusalink")
Select(browser.find_element(By.ID, "printer-kind")).select_by_value("octoprint")
put("name", "Workshop"); put("address", "http://127.0.0.1:5055"); put("api_key", "wrong")
press("Check the connection"); first = result(""); print("wrong key:", first); shot("page-4-wrong-key")
put("api_key", KEY); press("Check the connection"); second = result(first); print("right key:", second); shot("page-5-checked")
print("remove simulated ticked:", browser.find_element(By.ID, "printer-remove_simulated").is_selected())
press("Save printer"); print("save:", result(second)); shot("page-6-saving")
for _ in range(60):
    time.sleep(1)
    if "Workshop" in browser.find_element(By.TAG_NAME, "body").text: break
else:
    shot("page-7-not-back"); sys.exit("the new printer did not appear")
time.sleep(3); browser.execute_script("scrollTo(0,0)"); shot("page-7-own-printer")
print("page:", browser.find_element(By.TAG_NAME, "main").text[:1500])
# The saved printer is changed and removed again; the simulated one comes back.
press("Change"); time.sleep(1); shot("page-8-change"); press("Close")
press("Remove"); time.sleep(0.5); shot("page-9-remove-asks"); press("Yes, remove")
for _ in range(60):
    time.sleep(1)
    try:
        if "Try it out (simulated)" in browser.find_element(By.TAG_NAME, "body").text: break
    except Exception: pass
else:
    shot("page-10-not-back"); sys.exit("the simulated printer did not come back")
time.sleep(3); shot("page-10-simulated-back")
for entry in browser.get_log("browser"): print("console:", entry["level"], entry["message"][:300])
browser.quit()
print("commands sent to the stand-in printer:", sent)
if sent: sys.exit("a command reached the printer")
