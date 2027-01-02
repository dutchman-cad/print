"""The pictures of the app standard that come from the page: first screen, demo to its end, About, German, a real error."""
import os, signal, subprocess, sys, time
from selenium import webdriver
from selenium.webdriver.common.by import By

URL = "http://127.0.0.1:8730/"


def start(lang, dark=False, size="1280,800"):
    o = webdriver.ChromeOptions()
    for a in ("--headless=new", "--no-sandbox", f"--window-size={size}", f"--lang={lang}"): o.add_argument(a)
    o.add_experimental_option("prefs", {"intl.accept_languages": f"{lang},en"})
    b = webdriver.Chrome(options=o)
    b.execute_cdp_cmd("Emulation.setEmulatedMedia", {"features": [{"name": "prefers-color-scheme", "value": "dark" if dark else "light"}]})
    b.get(URL); time.sleep(3)
    return b


def whole(b, name):
    h = b.execute_script("return document.documentElement.scrollHeight"); w = b.execute_script("return innerWidth")
    wide = b.execute_script("return document.documentElement.scrollWidth")
    print(name, "page", wide, "x", h, "window", w, "SIDEWAYS SCROLL" if wide > w else "")
    b.set_window_size(w, h + 150); time.sleep(0.5); b.save_screenshot(f"shots/{name}.png")


step = sys.argv[1]
if step == "pages":
    for lang in ("en", "de"):
        for dark in (False, True):
            b = start(lang, dark); mode = "dark" if dark else "light"
            b.save_screenshot(f"shots/std-{lang}-{mode}.png"); whole(b, f"std-{lang}-{mode}-whole"); b.quit()
        b = start(lang, size="500,844"); whole(b, f"std-{lang}-narrow"); b.quit()
        b = start(lang); b.execute_script("document.getElementById('about').scrollIntoView()"); time.sleep(0.5)
        b.save_screenshot(f"shots/std-{lang}-about.png"); b.quit()
elif step == "demo":
    b = start("en"); b.find_element(By.ID, "demo-print").click(); time.sleep(8); b.save_screenshot("shots/std-demo-running.png")
    time.sleep(75); b.save_screenshot("shots/std-demo-done.png"); whole(b, "std-demo-done-whole"); b.quit()
elif step == "error":
    pages = {lang: start(lang) for lang in ("en", "de")}
    for pid in subprocess.run(["pgrep", "-f", "dutchman-print-app"], capture_output=True, text=True).stdout.split():
        if int(pid) != os.getpid():
            try: os.kill(int(pid), signal.SIGKILL)
            except ProcessLookupError: pass
    time.sleep(40)
    for lang, b in pages.items():
        b.save_screenshot(f"shots/std-error-{lang}.png"); print(lang, b.find_element(By.ID, "notice").text, "| buttons:", [x.text for x in b.find_elements(By.TAG_NAME, "button") if x.is_displayed()]); b.quit()
elif step == "before":  # the earlier build saves a printer of one's own, as its form does
    import json, urllib.request
    def ask(path, body=None):
        q = urllib.request.Request("http://127.0.0.1:8730" + path, json.dumps(body).encode() if body is not None else None, {"Content-Type": "application/json", "X-Dutchman-Print-App": "quit", "Origin": "http://127.0.0.1:8730"})
        return json.load(urllib.request.urlopen(q, timeout=20))
    ask("/app/printers/save", {"revision": ask("/app/printers")["revision"], "kind": "octoprint", "name": "Workshop", "address": "http://127.0.0.1:5055", "api_key": "stand-in-key", "remove_simulated": True})
    print(ask("/app/printers/restart", {})); time.sleep(12)
    b = start("en"); b.save_screenshot("shots/std-before-upgrade.png"); print(b.find_element(By.TAG_NAME, "body").text[:700]); b.quit()
elif step == "upgraded":
    b = start("en"); b.save_screenshot("shots/std-upgraded.png"); text = b.find_element(By.TAG_NAME, "body").text; b.quit()
    print("own printer kept:", "Workshop" in text and "Try it out" not in text); print(text[:900])
