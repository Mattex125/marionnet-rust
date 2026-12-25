"""monkey.py SEED SECONDS IMAGES — random clicks, drags, keys and texts on the window (branch for trials).
Prints one line at the end; exit 1 when the window has died, or no longer answers."""
import json, os, random, re, shutil, signal, socket, subprocess, sys, tempfile, threading, time
seed, lasts, images = int(sys.argv[1]), float(sys.argv[2]), sys.argv[3]
R = random.Random(seed)
home = tempfile.mkdtemp(prefix="monkey-%d-" % seed)
os.chdir(home)
LOG = open(tempfile.gettempdir() + "/monkey-%d.log" % seed, "w")
def log(*a): print(time.strftime("%H:%M:%S"), *a, file=LOG, flush=True)

class Window:
    def __init__(s):
        r, w = os.pipe()
        s.x11 = subprocess.Popen(["Xvfb", "-displayfd", str(w), "-screen", "0", "1280x900x24", "-nolisten", "tcp"], pass_fds=(w,), stderr=subprocess.DEVNULL)
        os.close(w); s.display = ":" + os.fdopen(r).readline().strip()
        s.dir = tempfile.mkdtemp(prefix="s", dir=home); s.sock = s.dir + "/c"
        s.env = dict(os.environ, HOME=home, DISPLAY=s.display, GDK_BACKEND="x11", GSK_RENDERER="cairo", NO_AT_BRIDGE="1", GTK_A11Y="none",
                     MARIONNET_TMPDIR=s.dir, MARIONNET_KERNELS_PATH=images + "/kernels", MARIONNET_FILESYSTEMS_PATH=images + "/filesystems")
        s.err = open(s.dir + "/err", "w")
        s.p = subprocess.Popen(["marionnet", "--control-socket", s.sock], env=s.env, stdout=s.err, stderr=s.err)
        t0 = time.time()
        while not os.path.exists(s.sock) and time.time() - t0 < 30: time.sleep(.05)
        s.main = None
        while s.main is None and time.time() - t0 < 60:
            for w, n in s.windows():
                if "Marionnet" in n and int(s.geometry(w).get("WIDTH", 0)) > 50: s.main = w; s.focus(w); break
            time.sleep(.1)
    def ask(s, line, t=60):
        c = socket.socket(socket.AF_UNIX); c.settimeout(t); c.connect(s.sock); c.sendall(line.encode() + b"\n"); b = b""
        while not b.endswith(b"\n"):
            x = c.recv(65536)
            if not x: break
            b += x
        c.close(); return json.loads(b) if b.strip() else {}
    def x(s, *a, t=20): return subprocess.run(["xdotool", *map(str, a)], env=s.env, capture_output=True, text=True, timeout=t).stdout.strip()
    def windows(s): return [(int(i), s.x("getwindowname", i)) for i in s.x("search", "--onlyvisible", "--name", ".*").split()]
    def geometry(s, w): return dict(l.split("=") for l in s.x("getwindowgeometry", "--shell", w).splitlines() if "=" in l)
    def focus(s, w): s.x("windowfocus", w); time.sleep(.05)
    def key(s, k): s.x("key", "--clearmodifiers", k); time.sleep(.08)
    def type(s, text): s.x("type", "--clearmodifiers", "--delay", 4, "--", text, t=60); time.sleep(.1)
    def click(s, x, y, b=1, n=1): s.x("mousemove", x, y); time.sleep(.05); s.x("click", "--repeat", n, "--delay", 60, b); time.sleep(.15)
    def drag(s, x1, y1, x2, y2):
        s.x("mousemove", x1, y1); time.sleep(.05); s.x("mousedown", 1); time.sleep(.05)
        for i in range(1, 5): s.x("mousemove", x1 + (x2 - x1) * i // 4, y1 + (y2 - y1) * i // 4); time.sleep(.02)
        s.x("mouseup", 1); time.sleep(.15)
    def said(s): return open(s.dir + "/err", errors="replace").read()
    def end(s):
        if s.p.poll() is None:
            try: s.ask("quit", 20)
            except Exception: pass
            try: s.p.wait(60)
            except Exception: s.p.kill(); s.p.wait()
        s.x11.terminate(); s.x11.wait(); return s.p.returncode

KEYS = "Delete Return Escape Escape Tab Tab Tab space Up Down Left Right shift+Right F2 F10 Menu shift+F10 ctrl+a ctrl+z ctrl+y ctrl+c ctrl+v ctrl+x ctrl+k ctrl+0 ctrl+1 ctrl+plus ctrl+minus ctrl+shift+a alt+1 alt+2 alt+3 alt+4 alt+5 ctrl+s ctrl+comma ctrl+question BackSpace Home End Page_Down Page_Up shift+Tab ctrl+Tab ctrl+Return F1 F11".split()
TEXTS = ["m1", "a b", "10.0.0.1/24", "2001:db8::1/64", "x" * 80, "-1", "99999999999", "\u00e9\u2603", "<b>", "10%", "'\"", "0", "255", "S1", "../x", "fe80::1", "02:04:06:00:00:01", "1500", "ciao  ciao", "R&D"]
VERBS = ["add machine", "add switch", "add router", "add hub", "start-all", "poweroff-all", "shutdown-all", "status", "defects", "history", "ifconfig", "suspend", "resume"]
trouble, seen = [], set()
def wrong(what): trouble.append(what); log("WRONG", what)
def fill(w):
    try:
        w.ask("new %s/p%d.mar" % (w.dir, R.randrange(10**6)))
        for c in ("add machine m1", "add machine m2", "add router edge", "add switch S1", "add switch S2", "add hub H1", "add world_gateway G1", "add nat_bridge N1", "add cloud C1", "connect d1 m1:eth0 S1:port1", "connect d2 m2:eth0 S1:port2", "connect c1 S1:port3 S2:port3 --crossover", "connect d3 edge:port0 S2:port1", "connect d4 H1:port1 G1:port1", "connect d5 C1:port0 H1:port2"): w.ask(c)
        log("a new project")
    except Exception as e: log("new:", e)
def words(text):
    for l in text.splitlines():
        if not l.strip() or "dconf" in l or "EGL" in l: continue
        same = re.sub(r"0x[0-9a-f]+|[0-9]+", "#", l)[:200]
        if same not in seen: seen.add(same); log("STDERR", l[:600])
def look():
    global w
    if w.p.poll() is not None:
        rc, e = w.p.returncode, w.said(); log("ended", rc); words(e)
        if rc != 0 or "panick" in e: wrong("ended with %s: %s" % (rc, e[-600:]))
        w.x11.terminate(); w = Window(); fill(w); return
    words(w.said())
def again():
    """It is told to end, in one of three ways, while the window is busy: it ends well, and is started again."""
    global w
    how = R.choice(("quit", "signal", "key")); log("ends by", how); old, stop = w, []
    if how != "quit":  # (with everything off and saved there is no question to answer; an open menu or dialog has all the keys for itself)
        for _ in range(4): old.key("Escape")
        old.ask("poweroff-all"); old.ask("wait-all --state=off --timeout=50", 60); saved = old.ask("save", 60); log("save", json.dumps(saved)[:300])
        if not saved.get("ok"): how = "quit"
    def busy():
        k = 0
        while not stop:
            k += 1
            try: old.x("mousemove", 300 + k * 37 % 500, 200 + k * 53 % 400, "click", "--repeat", 4, "--delay", 5, 4 + k % 2, t=10); how == "quit" and old.ask("set m1 label w%d" % k, 5)
            except Exception: return
    t = threading.Thread(target=busy); t.start(); time.sleep(R.random())
    try:
        if how == "quit": old.ask("quit --no-save", 30)
        elif how == "signal": old.p.send_signal(signal.SIGTERM)
        else: old.key("ctrl+q")
    except Exception as e: log("ends by", how, repr(e))
    try: rc = old.p.wait(60)
    except Exception:
        rc = "still there"
        try:
            s = old.ask("status", 10); log(json.dumps(s)[:600]); log(old.windows())
            if how != "quit" and not s.get("saved"): rc = 0; log("it asks, rightly")
            subprocess.run("import -window root %s/monkey-%d-%d.png" % (tempfile.gettempdir(), seed, len(ends)), shell=True, env=old.env)
        except Exception as e: log(repr(e))
    stop.append(1); t.join()
    if rc != 0: wrong("ends by %s: %s %s" % (how, rc, old.said()[-300:]))
    if rc != 0: print("%s: %s\n%s" % (how, rc, "\n".join(open(LOG.name).read().split("\n")[-26:])), flush=True)
    ends.append(how); old.end(); words(old.said()); w = Window(); fill(w)
ends = []
def tidy():
    for i, name in w.windows():
        if i != w.main and int(w.geometry(i).get("WIDTH", 0)) > 300 and name: w.focus(i); w.key("Escape"); log("closes", name)
    g = w.geometry(w.main)
    if (g.get("X"), g.get("Y")) != ("0", "0"): w.x("windowmove", w.main, 0, 0)
    if (g.get("WIDTH"), g.get("HEIGHT")) != ("1200", "800"): w.x("windowsize", w.main, 1200, 800)
    w.focus(w.main)
    t = time.time()
    try:
        if not w.ask("status", 45)["active"]: fill(w)
    except Exception as e: return wrong("no answer to status: %r" % e)
    if time.time() - t > 1: wrong("status took %.1f s" % (time.time() - t))
w = Window(); fill(w); t0 = time.time(); n = 0
while time.time() - t0 < lasts:
    n += 1; p = R.random(); X, Y = R.randrange(1200), R.randrange(800)
    try:
        if R.random() < .012: look(); tidy(); again()
        elif p < .34: log("click", X, Y); w.click(X, Y)
        elif p < .42: X, Y = R.randrange(190, 1200), R.randrange(60, 750); log("menu", X, Y); w.click(X, Y, b=3)
        elif p < .48: log("double", X, Y); w.click(X, Y, n=2)
        elif p < .56: a = (X, R.randrange(50, 750), R.randrange(190, 1200), R.randrange(60, 750)); log("drag", *a); w.drag(*a)
        elif p < .61: Y = R.choice((108, 183, 231, 279, 354, 402, 450, 498, 543)); log("palette", Y); w.click(80, Y)
        elif p < .80: k = R.choice(KEYS); log("key", k); w.key(k)
        elif p < .88: t = R.choice(TEXTS); log("text", t); w.type(t)
        elif p < .93: log("wheel", X, Y); w.click(X, Y, b=R.choice((4, 5)), n=R.randrange(1, 8))
        elif p < .97:
            c = R.choice(VERBS)
            if c.startswith("add"): c += " q%d" % R.randrange(10**6)
            elif c in ("suspend", "resume"): c += " m1"
            log("channel", c); log(json.dumps(w.ask(c))[:160])
        else:
            for i, name in w.windows():
                if i != w.main and int(w.geometry(i).get("WIDTH", 0)) > 50: w.focus(i); w.key("Escape"); log("closes", name)
            w.focus(w.main)
    except subprocess.TimeoutExpired: wrong("xdotool waits")
    except Exception as e:
        if w.p.poll() is None: log("error", repr(e))
    if n % 10 == 0: look(); tidy()
look(); t = time.time(); rc = w.end(); words(w.said())
if rc != 0: wrong("quit: %s" % rc)
print("seed %d: %d actions, ended and started again %d times, %d wrong %s, quit %s in %.1f s; on stderr: %s" % (seed, n, len(ends), len(trouble), trouble[:4], rc, time.time() - t, sorted(seen)[:12]))
shutil.rmtree(home, ignore_errors=True)
sys.exit(1 if trouble else 0)
