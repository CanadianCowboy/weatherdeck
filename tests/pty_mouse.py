#!/usr/bin/env python3
"""Pseudo-terminal test for the mouse-driven weather TUI.

Runs the real binary in a PTY sized 124x38 and injects real xterm SGR mouse
escape sequences (1006 mode): hover moves, left clicks, right clicks, wheel
zoom, drag pan, plus a clean quit through 'q' and through SIGTERM.  A small
ANSI screen emulator reconstructs the text grid so the test can locate labels
on screen and click the exact cell.

Usage: python3 tests/pty_mouse.py          (WEATHER_TUI_BIN overrides the binary)
"""

import codecs
import fcntl
import os
import pty
import re
import select
import signal
import struct
import sys
import tempfile
import termios
import time
import unicodedata

COLS, ROWS = 124, 38
HERE = os.path.dirname(os.path.abspath(__file__))


def log(msg):
    print(f"[pty] {msg}", flush=True)


class Screen:
    """Tiny ANSI/VT screen model: enough for ratatui's cursor moves + UTF-8."""

    def __init__(self, cols, rows):
        self.cols = cols
        self.rows = rows
        self.grid = [[" "] * cols for _ in range(rows)]
        self.r = 0
        self.c = 0
        self.dec = codecs.getincrementaldecoder("utf-8")("replace")
        self.state = "text"
        self.csi = ""
        self.raw = bytearray()

    def feed(self, data):
        self.raw.extend(data)
        for ch in self.dec.decode(data):
            self._feed_char(ch)

    def _linefeed(self):
        self.r += 1
        if self.r >= self.rows:
            self.grid.pop(0)
            self.grid.append([" "] * self.cols)
            self.r = self.rows - 1

    def _put(self, ch):
        wide = unicodedata.east_asian_width(ch) in ("W", "F")
        w = 2 if wide else 1
        if self.c + w > self.cols:
            self.c = 0
            self._linefeed()
        self.grid[self.r][self.c] = ch
        if w == 2 and self.c + 1 < self.cols:
            self.grid[self.r][self.c + 1] = " "
        self.c += w

    def _feed_char(self, ch):
        if self.state == "text":
            if ch == "\x1b":
                self.state = "esc"
            elif ch == "\r":
                self.c = 0
            elif ch == "\n":
                self._linefeed()
            elif ch == "\b":
                self.c = max(0, self.c - 1)
            elif ch >= " " and ch != "\x7f":
                self._put(ch)
            return
        if self.state == "esc":
            if ch == "[":
                self.state = "csi"
                self.csi = ""
            elif ch == "]":
                self.state = "osc"
            elif ch in "()#%":
                self.state = "skip1"
            elif ch in "P_^X":
                self.state = "osc"
            else:
                self.state = "text"
            return
        if self.state == "skip1":
            self.state = "text"
            return
        if self.state == "csi":
            if "@" <= ch <= "~":
                self._handle_csi(self.csi, ch)
                self.state = "text"
            else:
                self.csi += ch
            return
        if self.state == "osc":
            # OSC payloads (title, OSC 52 clipboard) end with BEL or ESC \.
            if ch == "\x07":
                self.state = "text"
            elif ch == "\x1b":
                self.state = "oscesc"
            return
        if self.state == "oscesc":
            self.state = "text"
            return

    def _handle_csi(self, params, final):
        if final in "hl" or params.startswith(("?", ">", "<", "=")):
            return
        if final in ("H", "f"):
            bits = params.split(";")
            row = int(bits[0]) if bits and bits[0].isdigit() else 1
            col = int(bits[1]) if len(bits) > 1 and bits[1].isdigit() else 1
            self.r = min(self.rows - 1, max(0, row - 1))
            self.c = min(self.cols - 1, max(0, col - 1))
        elif final == "J":
            if params in ("", "0"):
                for c in range(self.c, self.cols):
                    self.grid[self.r][c] = " "
                for r in range(self.r + 1, self.rows):
                    self.grid[r] = [" "] * self.cols
            else:
                self.grid = [[" "] * self.cols for _ in range(self.rows)]
                if params in ("2", "3"):
                    self.r = 0
                    self.c = 0
        elif final == "K":
            mode = params or "0"
            if mode == "0":
                for c in range(self.c, self.cols):
                    self.grid[self.r][c] = " "
            elif mode == "2":
                self.grid[self.r] = [" "] * self.cols
            elif mode == "1":
                for c in range(0, self.c + 1):
                    self.grid[self.r][c] = " "
        elif final in ("A", "B", "C", "D"):
            n = int(params) if params.isdigit() else 1
            if final == "A":
                self.r = max(0, self.r - n)
            elif final == "B":
                self.r = min(self.rows - 1, self.r + n)
            elif final == "C":
                self.c = min(self.cols - 1, self.c + n)
            elif final == "D":
                self.c = max(0, self.c - n)
        elif final == "G":
            n = int(params) if params.isdigit() else 1
            self.c = min(self.cols - 1, max(0, n - 1))
        elif final == "d":
            n = int(params) if params.isdigit() else 1
            self.r = min(self.rows - 1, max(0, n - 1))
        elif final == "X":
            n = int(params) if params.isdigit() else 1
            for c in range(self.c, min(self.cols, self.c + n)):
                self.grid[self.r][c] = " "
        # Styles (m), private modes, cursor shapes and queries are ignored.

    def snapshot(self):
        return "\n".join("".join(row).rstrip() for row in self.grid)

    def find(self, sub):
        """Return the 0-based (col, row) of the first cell of `sub`, or None."""
        for r, row in enumerate(self.grid):
            line = "".join(row)
            idx = line.find(sub)
            if idx >= 0:
                return (idx, r)
        return None

    def has(self, sub):
        return self.find(sub) is not None


class Session:
    def __init__(self, binary, workdir):
        self.screen = Screen(COLS, ROWS)
        self.binary = binary
        cfg = os.path.join(workdir, "config.toml")
        if not os.path.exists(cfg):
            with open(cfg, "w") as f:
                f.write("mouse = true\n")
        cache = os.path.join(workdir, "cache")
        os.makedirs(cache, exist_ok=True)
        env = os.environ.copy()
        env.update(
            {
                "TERM": "xterm-256color",
                "COLORTERM": "truecolor",
                "LANG": "C.UTF-8",
                "LC_ALL": "C.UTF-8",
                "WEATHER_TUI_CONFIG": cfg,
                "WEATHER_TUI_CACHE": cache,
            }
        )
        pid, fd = pty.fork()
        if pid == 0:
            try:
                os.execvpe(binary, [binary], env)
            finally:
                os._exit(127)
        self.pid = pid
        self.fd = fd
        self.eof = False
        self.exit_status = None
        # Set the PTY size right away so the app starts at 124x38.
        fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))

    def pump(self, timeout=0.05):
        if self.eof:
            return False
        try:
            r, _, _ = select.select([self.fd], [], [], timeout)
        except (OSError, ValueError):
            self.eof = True
            return False
        if not r:
            return False
        try:
            data = os.read(self.fd, 65536)
        except OSError:
            data = b""
        if not data:
            self.eof = True
            return False
        self.screen.feed(data)
        return True

    def settle(self, seconds=0.25):
        end = time.time() + seconds
        while time.time() < end:
            self.pump(0.03)

    def wait_for(self, pred, timeout=8.0, desc=""):
        deadline = time.time() + timeout
        while time.time() < deadline:
            self.pump(0.05)
            if pred(self.screen):
                return
            if self.eof:
                break
        raise AssertionError(f"timeout waiting for {desc}\n--- screen ---\n{self.screen.snapshot()}")

    def wait_text(self, sub, timeout=8.0):
        self.wait_for(lambda s: s.has(sub), timeout, f"text {sub!r}")

    def wait_gone(self, sub, timeout=6.0):
        self.wait_for(lambda s: not s.has(sub), timeout, f"{sub!r} to disappear")

    def send(self, data):
        os.write(self.fd, data)

    def mouse(self, code, col, row, press=True):
        final = "M" if press else "m"
        self.send(f"\x1b[<{code};{col + 1};{row + 1}{final}".encode())

    def hover(self, col, row):
        self.mouse(35, col, row)
        self.settle(0.12)

    def left_click(self, col, row):
        self.mouse(35, col, row)
        self.settle(0.08)
        self.mouse(0, col, row, True)
        self.settle(0.03)
        self.mouse(0, col, row, False)

    def right_click(self, col, row):
        self.mouse(35, col, row)
        self.settle(0.08)
        self.mouse(2, col, row, True)
        self.settle(0.03)
        self.mouse(2, col, row, False)

    def wait_exit(self, timeout=6.0):
        deadline = time.time() + timeout
        while time.time() < deadline:
            try:
                wpid, status = os.waitpid(self.pid, os.WNOHANG)
            except ChildProcessError:
                wpid, status = self.pid, self.exit_status or 0
            if wpid == self.pid:
                self.exit_status = status
                # Drain whatever the app wrote on its way out.
                end = time.time() + 0.8
                while time.time() < end and not self.eof:
                    self.pump(0.05)
                return status
            self.pump(0.05)
        return None


def view_sig(screen):
    """Text of the radar info VIEW line (coordinates change on pan/origin)."""
    for line in screen.snapshot().splitlines():
        if "VIEW" in line:
            return line.strip()
    return ""


def zoom_of(screen):
    m = re.search(r"RADAR SCOPE.*?Z(\d)", screen.snapshot())
    return int(m.group(1)) if m else None


def tab_pos(screen, token):
    pos = screen.find(token)
    assert pos is not None, f"tab {token!r} not on screen:\n{screen.snapshot()}"
    return pos


def click_tab(sess, token, expect, timeout=6.0):
    """Click a tab, retrying if the layout shifted between read and click."""
    deadline = time.time() + timeout
    last_err = None
    while time.time() < deadline:
        sess.pump(0.05)
        pos = sess.screen.find(token)
        if pos is None:
            continue
        x, y = pos[0] + 1, pos[1]  # inside the " N:LABEL " tab
        sess.left_click(x, y)
        settle_end = time.time() + 0.6
        while time.time() < settle_end:
            sess.pump(0.04)
            if sess.screen.has(expect):
                return
        last_err = f"after clicking {token!r} at ({x},{y}) expected {expect!r}"
    raise AssertionError(f"tab click failed: {last_err}\n--- screen ---\n{sess.screen.snapshot()}")


def run_main_session(binary, workdir):
    s = Session(binary, workdir)
    try:
        s.wait_text("NORAD//WX FIELD CONSOLE", 15)
        s.wait_for(lambda sc: sc.has("1:DASH") and sc.has("1:DASH") and sc.has("2:RADAR"), 8, "tab bar")
        log("console booted, header + tabs visible")
        raw = bytes(s.screen.raw)
        assert b"?1049h" in raw, "alternate screen not enabled"
        assert b"?1006h" in raw, "SGR mouse mode (1006) not enabled"
        assert b"?1003h" in raw or b"?1002h" in raw, "mouse move/drag tracking not enabled"
        assert b"?1000h" in raw, "mouse button tracking not enabled"
        log("mouse capture enabled: SGR 1006 + button/motion tracking, alt screen on")

        # ---- Dropdown pickers: right click, left click, keys -------------
        s.wait_for(lambda sc: sc.has("MAP FULL") and sc.has("UNITS AUTO"), 6, "controls strip")
        pos = s.screen.find("MAP FULL")
        assert pos is not None, s.screen.snapshot()
        s.right_click(pos[0] + 2, pos[1])
        s.wait_text("SELECT // MAP UNDERLAY", 5)
        item = s.screen.find("COAST")
        assert item is not None, s.screen.snapshot()
        s.left_click(item[0] + 2, item[1])
        s.wait_gone("SELECT //", 4)
        s.wait_text("MAP COAST", 4)
        log("right click on MAP control opened its picker; a real click on COAST applied it")
        pos = s.screen.find("MAP COAST")
        assert pos is not None, s.screen.snapshot()
        s.left_click(pos[0] + 2, pos[1])
        s.wait_text("SELECT // MAP UNDERLAY", 5)
        assert s.screen.has("▸● COAST") or s.screen.has("▸ ● COAST") or s.screen.has("COAST"), s.screen.snapshot()
        s.send(b"\x1b[B")  # Down -> BORDERS
        s.settle(0.12)
        s.send(b"\r")  # Enter picks
        s.wait_gone("SELECT //", 4)
        s.wait_text("MAP BORDERS", 4)
        log("left click on MAP control opened the picker; Down + Enter moved the underlay to BORDERS")
        s.send(b"g")
        s.wait_text("SELECT // RADAR RANGE", 5)
        s.send(b"\x1b")  # Esc closes
        s.wait_gone("SELECT //", 4)
        log("key 'g' opened the radar range picker and Esc closed it")
        s.send(b"s")
        s.wait_text("SELECT // SAVED LOCATIONS", 5)
        s.wait_text("Detect location (auto)", 4)
        s.send(b"\x1b")
        s.wait_gone("SELECT //", 4)
        log("key 's' opened the saved-location picker with the detect-location entry")

        # ---- Radar tab: click tab ----------------------------------------
        click_tab(s, "2:RADAR", "RADAR SCOPE")
        log("left click on 2:RADAR opened the radar scope")

        # ---- Hover over a scope cell highlights it (crosshair marker) ----
        pos = s.screen.find("RADAR SCOPE")
        sx, sy = 30, pos[1] + 5
        s.hover(sx, sy)
        s.wait_for(lambda sc: "┼" in sc.snapshot(), 5, "hover crosshair ┼ on the scope")
        log("hover over scope cell drew the ┼ crosshair")

        # ---- Right click on scope cell opens its context menu ------------
        pos = s.screen.find("RADAR SCOPE")
        sy = pos[1] + 5
        before_view = view_sig(s.screen)
        s.right_click(sx, sy)
        s.wait_for(lambda sc: "CONTEXT MENU // RADAR" in sc.snapshot(), 5, "radar context menu")
        item = s.screen.find("Set as radar origin")
        assert item is not None, s.screen.snapshot()
        # Hover the menu item, then left click it.
        s.hover(item[0] + 3, item[1])
        s.left_click(item[0] + 3, item[1])
        s.wait_gone("CONTEXT MENU", 5)
        s.wait_for(lambda sc: view_sig(sc) != before_view and view_sig(sc) != "", 5, "VIEW line to change after Set as radar origin")
        log(f"right-click menu action ran: {before_view!r} -> {view_sig(s.screen)!r}")

        # ---- Left click pins a cell and fills the PIN readout ------------
        pos = s.screen.find("RADAR SCOPE")
        sy = pos[1] + 5
        s.left_click(sx, sy)
        s.wait_for(lambda sc: "click the scope to pin" not in sc.snapshot(), 5, "PIN readout after left click on scope")
        log("left click pinned a radar cell and updated the PIN readout")

        # ---- Wheel zooms the radar in and out ----------------------------
        pos = s.screen.find("RADAR SCOPE")
        sy = pos[1] + 5
        z0 = zoom_of(s.screen)
        assert z0 is not None, s.screen.snapshot()
        s.mouse(64, sx, sy)  # wheel up = zoom in
        s.wait_for(lambda sc: zoom_of(sc) == z0 + 1, 5, f"radar zoom {z0} -> {z0 + 1} on wheel up")
        s.mouse(65, sx, sy)  # wheel down = zoom out
        s.wait_for(lambda sc: zoom_of(sc) == z0, 5, f"radar zoom back to {z0} on wheel down")
        log(f"mouse wheel zoomed Z{z0} -> Z{z0 + 1} -> Z{z0}")

        # ---- Drag pans the radar (press, motion with button 32, release) --
        pos = s.screen.find("RADAR SCOPE")
        sy = pos[1] + 5
        before_pan = view_sig(s.screen)
        s.mouse(0, sx, sy, True)
        s.settle(0.05)
        for dx, dy in ((2, 1), (4, 2), (6, 2)):
            s.mouse(32, sx + dx, sy + dy)
            s.settle(0.05)
        s.mouse(0, sx + 6, sy + 2, False)
        s.wait_for(lambda sc: view_sig(sc) != before_pan and view_sig(sc) != "", 5, "VIEW line to change after drag pan")
        log(f"drag pan moved the radar view: {before_pan!r} -> {view_sig(s.screen)!r}")

        # ---- Back to dashboard, right click the CURRENT panel -------------
        click_tab(s, "1:DASH", "CURRENT")
        s.settle(0.2)
        pos = s.screen.find("CURRENT")
        assert pos is not None, s.screen.snapshot()
        s.right_click(pos[0] + 3, pos[1] + 1)
        s.wait_for(lambda sc: "CONTEXT MENU // CURRENT" in sc.snapshot(), 5, "CURRENT panel context menu")
        log("right click on the CURRENT panel opened its context menu")
        # Close the menu by clicking outside it (first click only closes it).
        hp = tab_pos(s.screen, "5:HELP")
        s.left_click(hp[0] + 1, hp[1])
        s.wait_gone("CONTEXT MENU", 4)
        click_tab(s, "5:HELP", "HELP // FIELD MANUAL")
        log("outside click closed the menu; 5:HELP tab opened the field manual")

        # ---- Right click on the help panel -------------------------------
        pos = s.screen.find("HELP // FIELD MANUAL")
        assert pos is not None
        s.right_click(pos[0] + 3, pos[1] + 1)
        s.wait_for(lambda sc: "CONTEXT MENU // HELP" in sc.snapshot(), 5, "help panel context menu")
        log("right click on the HELP panel opened its context menu")
        dp = tab_pos(s.screen, "1:DASH")
        s.left_click(dp[0] + 1, dp[1])  # closes the menu
        s.wait_gone("CONTEXT MENU", 4)
        click_tab(s, "1:DASH", "CURRENT")
        log("menu closed with an outside click; dashboard restored")

        # ---- SIGTERM must restore the terminal and exit 0 ----------------
        s.send(b"")
        os.kill(s.pid, signal.SIGTERM)
        status = s.wait_exit(8)
        assert status is not None, "app did not exit after SIGTERM"
        assert os.WIFEXITED(status), f"not a normal exit: status {status}"
        assert os.WEXITSTATUS(status) == 0, f"exit code {os.WEXITSTATUS(status)} after SIGTERM"
        tail = bytes(s.screen.raw)
        _assert_restored(tail, "SIGTERM")
        log("SIGTERM restored the terminal (alt screen off, mouse capture off, cursor shown), exit 0")
    finally:
        try:
            os.kill(s.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass


def _assert_restored(raw, how):
    for seq, what in (
        (b"?1006l", "SGR mouse mode off"),
        (b"?1000l", "mouse button tracking off"),
        (b"?1049l", "alternate screen off"),
        (b"?25h", "cursor shown"),
    ):
        assert seq in raw, f"{how}: missing restore sequence {what} ({seq!r})"


def run_quit_session(binary, workdir):
    s = Session(binary, workdir)
    try:
        s.wait_text("NORAD//WX FIELD CONSOLE", 15)
        raw = bytes(s.screen.raw)
        assert b"?1006h" in raw, "SGR mouse mode not enabled on startup"
        s.send(b"q")
        status = s.wait_exit(6)
        assert status is not None, "app did not exit after pressing q"
        assert os.WIFEXITED(status) and os.WEXITSTATUS(status) == 0, f"bad exit status {status}"
        _assert_restored(bytes(s.screen.raw), "q quit")
        log("'q' quit with clean terminal restore, exit 0")
    finally:
        try:
            os.kill(s.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass


def main():
    binary = os.environ.get("WEATHER_TUI_BIN") or os.path.join(HERE, "..", "target", "debug", "weather-tui")
    binary = os.path.abspath(binary)
    assert os.path.exists(binary), f"binary not found: {binary}"
    with tempfile.TemporaryDirectory(prefix="wxpty-") as d1, tempfile.TemporaryDirectory(prefix="wxpty-") as d2:
        run_main_session(binary, d1)
        run_quit_session(binary, d2)
    log("all PTY mouse checks passed")


if __name__ == "__main__":
    try:
        main()
    except AssertionError as e:
        print(f"[pty] FAIL: {e}", file=sys.stderr)
        sys.exit(1)
