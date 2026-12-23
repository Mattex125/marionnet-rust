# lab.py — trial branch only: two machines, a router, a switch, a way out, driven as a script would
import json, os, socket, subprocess, sys, time
sock = "/tmp/lab.sock"
if os.path.exists(sock): os.unlink(sock)
srv = subprocess.Popen(["marionnet", "--headless", "--control-socket", sock])
for _ in range(300):
    if os.path.exists(sock): break
    time.sleep(0.2)
def ask(line, must=True):
    s = socket.socket(socket.AF_UNIX); s.settimeout(400); s.connect(sock); s.sendall((line + "\n").encode())
    data = b""
    while not data.endswith(b"\n"):
        c = s.recv(65536)
        if not c: break
        data += c
    r = json.loads(data)
    if must and not r.get("ok"): sys.exit(f"{line}: {r}")
    return r
import atexit; atexit.register(srv.terminate)
t0 = time.time()
for line in ["new " + os.path.expanduser("~/lab.mar"),
             "add machine m1 --ports=2", "add machine m2", "add router R1", "add switch S1", "add world_gateway G1",
             "connect c1 m1:eth0 S1:port1", "connect c2 R1:port0 S1:port2", "connect c3 m2:eth0 R1:port1 --crossover",
             "connect c4 m1:eth1 G1:port1",
             "ifconfig-set m1 eth0 ipv4-address 192.168.1.1/24", "ifconfig-set m1 eth0 ipv4-gateway 192.168.1.254",
             "ifconfig-set R1 port0 ipv4-address 192.168.1.254/24", "ifconfig-set R1 port1 ipv4-address 192.168.2.254/24",
             "ifconfig-set m2 eth0 ipv4-address 192.168.2.1/24", "ifconfig-set m2 eth0 ipv4-gateway 192.168.2.254",
             "ifconfig-set m1 eth0 ipv6-address fd00:1::1/64", "ifconfig-set m1 eth0 ipv6-gateway fd00:1::fe",
             "ifconfig-set R1 port0 ipv6-address fd00:1::fe/64", "ifconfig-set R1 port1 ipv6-address fd00:2::fe/64",
             "ifconfig-set m2 eth0 ipv6-address fd00:2::1/64", "ifconfig-set m2 eth0 ipv6-gateway fd00:2::fe"]:
    r = ask(line)
    if line.startswith("add m") or line.startswith("add r"): print(r["component"], r["fields"].get("distrib"), r["fields"].get("kernel"))
print("start-all", ask("start-all").get("count"), ask("wait-all --state=on --timeout=300").get("waited"))
def ex(name, cmd, timeout=120):
    r = ask(f"exec {name} --timeout={timeout} -- {cmd}", must=False)
    out = (r.get("output") or str(r)).strip()
    print(f"--- {name}: {cmd}\n{out}")
    return out
ok = True
for _ in range(20):
    out = ex("m1", "ping -c 3 -W 5 192.168.2.1")
    if " 0% packet loss" in out: break
    time.sleep(3)
else: ok = False
ex("m1", "traceroute -n -w 3 192.168.2.1")
for _ in range(20):
    if " 0% packet loss" in ex("m1", "ping6 -c 3 -W 5 fd00:2::1"): break
    time.sleep(3)
else: ok = False
ex("m1", "ip -6 route")
out = ex("m1", "dhclient eth1 2>&1 || udhcpc -i eth1; ip -br addr; ip route")
ex("m1", "ip route replace default via 10.0.2.2; echo nameserver 10.0.2.3 > /etc/resolv.conf; cat /etc/resolv.conf")
out = ex("m1", "wget -T 60 -qO- http://example.com | head -c 200")
ok = ok and "html" in out.lower()
print("poweroff-all", ask("poweroff-all").get("ok"), ask("wait-all --state=off --timeout=300").get("waited"))
print("save", ask("save").get("saved")); ask("quit --no-save", must=False)
try: srv.wait(60)
except Exception: srv.kill()
print("containers left:", subprocess.run("podman ps -aq 2>/dev/null | wc -l", shell=True, capture_output=True, text=True).stdout.strip())
print(f"lab: {'OK' if ok else 'FAILED'} in {time.time() - t0:.0f} s")
sys.exit(0 if ok else 1)
