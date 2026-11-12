#!/usr/bin/env python3
"""The decode worker's start-up warm-up (web/warmup.js) never holds up real
data for more than one tiny frame and never changes the output.

Headless Chromium runs the demo's decode worker for every codec. The reference
pass has warm-up off; the others send the first real packet immediately after
`ready` (before the warm-up has decoded anything), or a few milliseconds later
(while it is decoding). Every pass must show the same pixels, and the first
real packet's wait (round trip less the worker's own time on it) must stay
within the warm-up's longest tiny frame plus a scheduling allowance. Across the
delays, at least one pass per codec must have stopped the warm-up after it had
decoded some frames (the interrupt path), and the immediate pass before it had
decoded any.
"""
import functools
import http.server
from pathlib import Path
import threading
from playwright.sync_api import sync_playwright

WEB = Path(__file__).resolve().parents[1]
CODECS = ["h264", "hevc", "av1", "vp9", "av2", "vvc"]
# Delays (ms after `ready`) for the first real packet: immediate, then a spread
# that lands inside the warm-up on this machine (it takes 30-70 ms).
DELAYS_MS = [0, 2, 5, 10, 20, 35]
# Message passing and timer granularity between page and worker.
SCHEDULING_ALLOWANCE_MS = 8


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *_):
        pass


def main():
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Quiet, directory=str(WEB)))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    failures = []
    try:
        with sync_playwright() as p:
            browser = p.chromium.launch(headless=True)
            page = browser.new_page()
            errors = []
            page.on("pageerror", lambda error: errors.append(str(error)))
            page.goto(f"http://127.0.0.1:{server.server_port}/tests/warmup-interrupt.html")
            page.wait_for_function("window.ready")
            run = lambda **options: page.evaluate("o => window.runPass(o)", options)
            for codec in CODECS:
                reference = run(codec=codec, warmUp=False, delayMs=0)["hashes"]
                interrupted_mid = stopped_before = False
                for delay in DELAYS_MS:
                    out = run(codec=codec, warmUp=True, delayMs=delay)
                    report = out["report"]
                    if out["hashes"] != reference:
                        failures.append(f"{codec} delay {delay} ms: output differs from warm-up off")
                    bound = report["longestFrameMs"] + SCHEDULING_ALLOWANCE_MS
                    if out["firstWaitMs"] > bound:
                        failures.append(f"{codec} delay {delay} ms: first packet waited {out['firstWaitMs']:.1f} ms "
                                        f"(longest tiny frame {report['longestFrameMs']:.1f} ms)")
                    interrupted_mid |= report["stopped"] and report["frames"] > 0
                    stopped_before |= delay == 0 and report["stopped"] and report["frames"] == 0
                    print(f"{codec:5} delay {delay:2} ms: waited {out['firstWaitMs']:5.1f} ms, warm-up "
                          f"{'stopped' if report['stopped'] else 'finished'} after {report['frames']} frames "
                          f"(longest {report['longestFrameMs']:.1f} ms)")
                if not interrupted_mid:
                    failures.append(f"{codec}: no pass stopped the warm-up mid-way")
                if not stopped_before:
                    failures.append(f"{codec}: the immediate pass did not stop the warm-up before its first frame")
            browser.close()
            failures += errors
    finally:
        server.shutdown()
    if failures:
        raise SystemExit("FAIL warm-up interrupt:\n  " + "\n  ".join(failures))
    print("PASS warm-up interrupt: identical output, first packet waits at most one tiny frame")


if __name__ == "__main__":
    main()
