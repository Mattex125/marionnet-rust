// Level C — the machines that are containers: what a course asks of them beyond the contract.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// With `--guests container`, L3 says that a container answers as a UML guest does, K3 and K4
// that it does what a Kathará device does. These cases (played with `--guests container` only)
// are about what has no reference elsewhere: a machine takes no privilege on the computer; the
// tools of a networking course work in it, on the computer's own kernel, which loads what they
// need on demand; the computer's AppArmor profiles do not reach its programs; its disk, its
// terminals and its end are a machine's; it shares a network with a User-Mode Linux guest.
//
// A case asks many small facts, all of them, and tells together those that do not hold. A
// fact that needs a module the kernel of the computer does not have at all (`modprobe` knows
// none of that name) is named and left out.

use super::common::*;
use super::l3::{boot, write_work};
use crate::ensure;
use crate::session::{chown_tree, LaunchOpts, Session};
use crate::suite::{fail, skip, Case, Ctx, Fault, Level, Need, R};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

const BASE: &str = "--distrib=kathara-base";

/// What a machine answered: the output of a command that succeeded, or why it did not.
type Answer = Result<String, String>;

#[derive(Default)]
struct Facts {
    held: usize,
    wrong: Vec<String>,
    left_out: Vec<String>,
}

impl Facts {
    fn holds(&mut self, what: &str, a: Answer) {
        match a {
            Ok(_) => self.held += 1,
            Err(e) => self.wrong.push(format!("{what}: {e}")),
        }
    }

    /// The same, for what needs `module` of the computer's kernel.
    fn holds_with(&mut self, module: &str, what: &str, a: Answer) {
        if a.is_err() && !kernel_has(module) {
            self.left_out.push(format!("{what} (no {module})"));
        } else {
            self.holds(what, a);
        }
    }

    fn tell(self, ctx: &mut Ctx) -> R {
        ctx.note(format!("{} facts", self.held));
        if !self.left_out.is_empty() {
            ctx.note(format!(
                "left out, this kernel cannot: {}",
                self.left_out.join(", ")
            ));
        }
        if self.wrong.is_empty() {
            return Ok(());
        }
        fail(format!(
            "{} of {} facts do not hold\n  {}",
            self.wrong.len(),
            self.wrong.len() + self.held,
            self.wrong.join("\n  ")
        ))
    }
}

/// Does the kernel of this computer have `module`, loaded, built in, or to be loaded?
fn kernel_has(module: &str) -> bool {
    Command::new("modprobe")
        .args(["-n", "-q", module])
        .status()
        .is_ok_and(|s| s.success())
}

/// Run a line of shell in a machine (blanks in a row become one: it is a control request).
fn inside(s: &Session, vm: &str, line: &str) -> Answer {
    let r = s.ctl(&format!("exec {vm} --timeout=60 -- {line}"))?;
    let out = r.json["output"].as_str().unwrap_or(&r.raw).to_string();
    if r.json["status"].as_i64() == Some(0) {
        return Ok(out);
    }
    let last: Vec<&str> = out.lines().rev().take(4).collect();
    let last: Vec<&str> = last.into_iter().rev().collect();
    Err(format!("status {}: {}", r.json["status"], last.join(" / ")))
}

/// The same, tried once a second until it succeeds, `tries` times.
fn soon(tries: u32, mut ask: impl FnMut() -> Answer) -> Answer {
    let mut a = ask();
    for _ in 1..tries {
        if a.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
        a = ask();
    }
    a
}

fn refused(a: Answer) -> Answer {
    match a {
        Ok(out) => Err(format!("it succeeded: {}", out.trim())),
        Err(e) => Ok(e),
    }
}

fn that(holds: bool, otherwise: impl Into<String>) -> Answer {
    if holds {
        Ok(String::new())
    } else {
        Err(otherwise.into())
    }
}

fn text(a: Result<String, Fault>) -> Answer {
    a.map_err(|f| match f {
        Fault::Fail(m) | Fault::Skip(m) => m,
    })
}

/// The process of this computer that is `vm`, and the folder it keeps for itself.
fn process_of(s: &Session, vm: &str) -> Result<(u32, String), Fault> {
    let word = format!("umid={vm}");
    s.session_processes()
        .into_iter()
        .filter(|(_, c)| c.contains("marionnet-container"))
        .find_map(|(p, c)| {
            c.split_whitespace().any(|w| w == word).then_some(())?;
            let control = c
                .split_whitespace()
                .find_map(|w| w.strip_prefix("control="))?;
            Some((p, control.to_string()))
        })
        .ok_or_else(|| Fault::Fail(format!("no marionnet-container runs {vm}")))
}

/// The processes of a machine, by their numbers on this computer.
fn inhabitants(s: &Session, vm: &str) -> Result<Vec<u32>, Fault> {
    let (_, control) = process_of(s, vm)?;
    let first = std::fs::read_to_string(Path::new(&control).join("pid"))?;
    let ns = |pid: &str| std::fs::read_link(format!("/proc/{pid}/ns/pid")).ok();
    let machine = ns(first.trim());
    ensure!(machine.is_some(), "{vm} has no process {}", first.trim());
    Ok(std::fs::read_dir("/proc")?
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.bytes().all(|b| b.is_ascii_digit()))
        .filter(|n| ns(n) == machine)
        .filter_map(|n| n.parse().ok())
        .collect())
}

/// The first and last of the identities /etc/subuid gives the run user for its containers.
fn identities_given_to(user: &str) -> (u32, u32) {
    std::fs::read_to_string("/etc/subuid")
        .unwrap_or_default()
        .lines()
        .find_map(|l| {
            let mut f = l.split(':');
            (f.next()? == user).then_some(())?;
            let first: u32 = f.next()?.parse().ok()?;
            let many: u32 = f.next()?.trim().parse().ok()?;
            Some((first, first + many - 1))
        })
        .unwrap_or((0, 0))
}

// C-01 — whatever root does in a machine is done, on this computer, by an ordinary user.
fn c_01(ctx: &mut Ctx) -> R {
    let s = ctx.launch_default()?;
    let mut f = Facts::default();
    new_project(&s, "own.mar")?;
    play(
        &s,
        &format!("add machine m1 {BASE}\nadd router r1\nadd switch s1\nconnect c1 m1:eth0 s1:port1\nconnect c2 r1:port1 s1:port2"),
    )?;
    boot(&s, &["s1", "m1", "r1"], &["m1", "r1"])?;
    let user = s.env().run_uid;
    let (first, last) = identities_given_to(&s.env().run_user);
    let ns = |pid: u32| std::fs::read_link(format!("/proc/{pid}/ns/user")).ok();
    for vm in ["m1", "r1"] {
        let all = inhabitants(&s, vm)?;
        ensure!(all.len() > 1, "{vm} has {} processes", all.len());
        let mut strangers = vec![];
        for p in &all {
            let status = std::fs::read_to_string(format!("/proc/{p}/status")).unwrap_or_default();
            let ids = status
                .lines()
                .find_map(|l| l.strip_prefix("Uid:"))
                .unwrap_or("");
            let ours = |id: u32| id == user || (first..=last).contains(&id);
            if !ids
                .split_whitespace()
                .all(|i| i.parse().is_ok_and(|i: u32| i != 0 && ours(i)))
            {
                strangers.push(format!("process {p}: {}", ids.trim()));
            }
        }
        f.holds(
            &format!("every process of {vm} is the user's, or of an identity given to them"),
            that(strangers.is_empty(), strangers.join(", ")),
        );
        f.holds(
            &format!("{vm} is root of a user namespace of its own"),
            that(
                all.iter().all(|p| ns(*p).is_some() && ns(*p) != ns(1)),
                "it shares the computer's",
            ),
        );
    }
    f.holds(
        "no process that Marionnet starts is root's",
        that(
            s.session_processes().iter().all(|(p, _)| {
                std::fs::metadata(format!("/proc/{p}")).map_or(true, |m| m.uid() == user)
            }),
            format!("{:?}", s.session_processes()),
        ),
    );
    f.holds(
        "a file root writes in the shared folder is the user's",
        inside(&s, "m1", "touch /mnt/hostfs/by-root").and_then(|_| {
            let found = text(sh(&format!(
                "find '{}' -name by-root -printf '%U'",
                s.dir.join("tmp").display()
            )))?;
            that(found.trim() == user.to_string(), format!("of `{found}`"))
        }),
    );
    f.holds(
        "a machine cannot open a disk of this computer",
        refused(inside(
            &s,
            "m1",
            "mknod /tmp/disk b 8 0 && head -c1 /tmp/disk",
        )),
    );
    f.holds(
        "a machine sees its own processes only",
        refused(inside(&s, "m1", "pgrep -a 'marionnet-rs|vde_switch|Xvfb'")),
    );
    f.holds(
        "a machine's network settings are its own",
        inside(&s, "m1", "sysctl -w net.ipv4.icmp_ratelimit=777").and_then(|_| {
            let here = text(sh("cat /proc/sys/net/ipv4/icmp_ratelimit"))?;
            that(here.trim() != "777", "they changed this computer's")
        }),
    );
    f.holds(
        "no network card of a machine is on this computer's network",
        text(sh("ip -o link")).and_then(|l| that(!l.contains(" 02:04:06:"), l)),
    );
    // Marionnet reads and writes in the shared folder too: never through what root leaves there
    let mine = write_work(&s, "mine", "untouched\n")?;
    f.holds(
        "a link to a file of this computer, in the shared folder, is not read",
        inside(&s, "m1", &format!("ln -sfn {mine} /mnt/hostfs/report.md")).and_then(|_| {
            let r = s.ctl("log m1 report")?.raw;
            that(!r.contains("untouched"), r)
        }),
    );
    // the last fact: from here on m1 obeys no more
    let again = format!("while(1){{symlink(\"{mine}\",\"/mnt/hostfs/exec.request\")}}");
    let again = format!("(setsid perl -e '{again}' &>/dev/null &); sleep 1");
    f.holds(
        "nor written over, however fast root puts it back",
        inside(&s, "m1", &again).and_then(|_| {
            for _ in 0..50 {
                let _ = s.ctl("exec m1 --timeout=1 -- true");
                let now = std::fs::read_to_string(&mine).unwrap_or_default();
                that(now == "untouched\n", format!("it holds {now:?}"))?;
            }
            Ok(String::new())
        }),
    );
    f.tell(ctx)
}

/// h --- m2 === m1: a switch and a cable between m1 and m2 (eth0 and eth1), a cable from m2,
/// which routes, to h. The switch carries VLAN 10 on both ports.
fn laboratory(ctx: &Ctx) -> Result<Session, Fault> {
    let s = ctx.launch_default()?;
    new_project(&s, "lab.mar")?;
    play(
        &s,
        &format!(
            "add machine m1 --ports=2 {BASE}\nadd machine m2 --ports=3 {BASE}\n\
             add machine h {BASE}\nadd switch s1\n\
             connect c1 m1:eth0 s1:port1\nconnect c2 m2:eth0 s1:port2\n\
             connect c3 m1:eth1 m2:eth1 --crossover\nconnect c4 m2:eth2 h:eth0 --crossover\n\
             ifconfig-set m1 eth0 ipv4-address 10.0.0.1/24\n\
             ifconfig-set m2 eth0 ipv4-address 10.0.0.2/24\n\
             ifconfig-set m2 eth2 ipv4-address 192.168.7.1/24\n\
             ifconfig-set h eth0 ipv4-address 192.168.7.2/24\n\
             ifconfig-set h eth0 ipv4-gateway 192.168.7.1"
        ),
    )?;
    let vlan = "vlan/create 10\nvlan/addport 10 1\nvlan/addport 10 2\n";
    let vlan = write_work(&s, "vlan.rc", vlan)?;
    s.ok(&format!("rc-set s1 --from={vlan} --enable"))?;
    boot(&s, &["s1", "m1", "m2", "h"], &["m1", "m2", "h"])?;
    inside(&s, "m2", "sysctl -w net.ipv4.ip_forward=1")?;
    inside(&s, "m1", "ip route add 192.168.7.0/24 via 10.0.0.2")?;
    Ok(s)
}

/// The same line in m1 and m2: `ME` and `PEER` stand for 1 and 2, and the reverse.
fn both(s: &Session, line: &str) -> Answer {
    let of = |me: &str, peer: &str| line.replace("ME", me).replace("PEER", peer);
    inside(s, "m1", &of("1", "2"))?;
    inside(s, "m2", &of("2", "1"))
}

// C-02 — the network tools of a course.
fn c_02(ctx: &mut Ctx) -> R {
    let s = laboratory(ctx)?;
    let mut f = Facts::default();
    let m1 = |line: &str| inside(&s, "m1", line);
    let m2 = |line: &str| inside(&s, "m2", line);
    let h = |line: &str| inside(&s, "h", line);
    let ping = |to: &str| soon(5, || m1(&format!("ping -c2 -i0.2 -W2 {to}")));

    f.holds("ping through a switch", ping("10.0.0.2"));
    f.holds("ping through a router", ping("192.168.7.2"));
    f.holds(
        "traceroute shows the router",
        m1("traceroute -n -w1 -q1 192.168.7.2 | grep -E '^ *1 +10.0.0.2'"),
    );
    f.holds(
        "the settings of /proc/sys, written from inside",
        m1("sysctl -w net.ipv4.ip_forward=0 && grep -x 0 /proc/sys/net/ipv4/ip_forward && sysctl -w net.ipv4.ip_forward=1 net.ipv4.conf.all.rp_filter=0 net.ipv4.icmp_ratelimit=0 net.ipv4.conf.all.send_redirects=0"),
    );
    f.holds(
        "MTU and MAC address, changed while it runs",
        m1("ip link set eth0 mtu 1400 && ip link set eth0 down && ip link set eth0 address 02:04:06:aa:bb:cc && ip link set eth0 up && ip link show eth0 | grep 02:04:06:aa:bb:cc && ip link set eth0 mtu 1500"),
    );
    f.holds("ping with the new MAC address", ping("10.0.0.2"));
    f.holds(
        "ifconfig, route, arping",
        m1("ifconfig eth0 10.0.0.1 netmask 255.255.255.0 && route -n && arping -c2 -I eth0 10.0.0.2"),
    );
    f.holds(
        "tcpdump sees the traffic",
        m1("(ping -c6 -i0.4 10.0.0.2 >/dev/null 2>&1 &); timeout 10 tcpdump -c2 -ni eth0 icmp"),
    );
    // eth0 through the switch, which knows the VLAN; eth1 on a cable, which carries any frame
    for (card, net, what) in [("eth0", 0, "a switch"), ("eth1", 1, "a cable")] {
        let up = format!("ip link add link {card} name {card}.10 type vlan id 10 && ip addr add 10.10.{net}.ME/24 dev {card}.10 && ip link set {card} up && ip link set {card}.10 up");
        let there = format!("10.10.{net}.2");
        f.holds_with(
            "8021q",
            &format!("a tagged VLAN through {what}"),
            both(&s, &up).and_then(|_| ping(&there)),
        );
    }
    f.holds_with(
        "bridge",
        "a bridge with STP, by ip and by brctl",
        m1("ip link add br0 type bridge stp_state 1 && ip link set br0 up && ip link del br0 && brctl addbr br1 && brctl stp br1 on && brctl delbr br1"),
    );
    // these need a device that comes with the module, which `ip tunnel` cannot have loaded
    // from a machine: the stand-in of marionnet-container-init does
    for (mode, module) in [("ipip", "ipip"), ("gre", "ip_gre")] {
        let loaded = Path::new("/sys/module").join(module).exists();
        let a = both(
            &s,
            &format!("ip tunnel add t{mode} mode {mode} local 10.0.0.ME remote 10.0.0.PEER && ip addr add 10.20.0.ME/30 dev t{mode} && ip link set t{mode} up"),
        )
        .and_then(|_| ping("10.20.0.2"));
        if a.is_ok() && !loaded {
            ctx.note(format!("{module} loaded on demand"));
        }
        f.holds_with(module, &format!("ip tunnel, {mode}"), a);
        let _ = both(&s, &format!("ip tunnel del t{mode}"));
    }
    f.holds_with(
        "vxlan",
        "VXLAN between two machines",
        both(&s, "ip link add vx0 type vxlan id 5 dev eth0 remote 10.0.0.PEER dstport 4789 && ip addr add 10.30.0.ME/24 dev vx0 && ip link set vx0 up")
            .and_then(|_| ping("10.30.0.2")),
    );
    // the shortest of a few round trips, with the delay and without: on a slow computer the
    // average has the computer in it
    let shortest = || -> Result<f64, String> {
        let out = m1("ping -c5 -i0.2 -W2 10.0.0.2 | grep ^rtt")?;
        let (_, times) = out.split_once("= ").ok_or(&out)?;
        let first = times.split('/').next().and_then(|t| t.parse().ok());
        first.ok_or(out)
    };
    let without = shortest();
    f.holds_with(
        "sch_netem",
        "tc netem: 50 ms of delay, measured",
        m2("tc qdisc add dev eth0 root netem delay 50ms").and_then(|_| {
            let with = shortest();
            m2("tc qdisc del dev eth0 root")?;
            let (without, with) = (without?, with?);
            that(
                with >= 45.0 && with - without > 25.0,
                format!("{with} ms, and {without} without it"),
            )
        }),
    );
    f.holds_with(
        "sch_tbf",
        "tc tbf",
        m2("tc qdisc add dev eth0 root tbf rate 1mbit burst 32kbit latency 400ms && tc qdisc del dev eth0 root"),
    );
    f.holds(
        "a route with two next hops",
        m1("ip route add 9.9.9.0/24 nexthop via 10.0.0.2 nexthop via 10.0.0.3 && ip route show 9.9.9.0/24 | grep nexthop && ip route del 9.9.9.0/24"),
    );
    f.holds(
        "policy routing (ip rule)",
        m1("ip rule add from 5.5.5.5 table 100 && ip rule show | grep 5.5.5.5 && ip rule del from 5.5.5.5 table 100"),
    );
    f.holds_with(
        "ipv6",
        "IPv6 addresses from a router's announcements (radvd)",
        m2("sysctl -qw net.ipv6.conf.all.forwarding=1 && printf 'interface eth0 { AdvSendAdvert on; MinRtrAdvInterval 3; MaxRtrAdvInterval 4; prefix 2001:db8:5::/64 { }; };' > /etc/radvd.conf && radvd -m logfile -l /tmp/radvd.log")
            .and_then(|_| soon(15, || m1("ip -6 addr show dev eth0 | grep 2001:db8:5:"))),
    );
    f.holds(
        "DHCP, from dnsmasq to dhclient",
        m2("(dnsmasq -d -i eth2 --bind-interfaces --dhcp-range=192.168.7.50,192.168.7.60,1h --port=0 >/tmp/dnsmasq.log 2>&1 &)")
            .and_then(|_| h("sleep 1; ip addr flush dev eth0; timeout 30 dhclient -1 -v eth0; ip -4 addr show dev eth0 | grep -E '192[.]168[.]7[.](5[0-9]|60)/'")),
    );
    f.tell(ctx)
}

// C-03 — the firewall: rules that the kernel of this computer applies in the machine only.
fn c_03(ctx: &mut Ctx) -> R {
    let s = laboratory(ctx)?;
    let mut f = Facts::default();
    let m1 = |line: &str| inside(&s, "m1", line);
    let m2 = |line: &str| inside(&s, "m2", line);
    let h = |line: &str| inside(&s, "h", line);
    let once = "ping -c1 -W1 10.0.0.2";
    soon(5, || m1(once))?;
    f.holds(
        "a DROP blocks, and its removal opens again",
        m2("iptables -A INPUT -p icmp -j DROP")
            .and_then(|_| refused(m1(once)))
            .and_then(|_| m2("iptables -D INPUT -p icmp -j DROP"))
            .and_then(|_| soon(3, || m1(once))),
    );
    f.holds(
        "the state of the connections",
        m2("iptables -A INPUT -m state --state ESTABLISHED,RELATED -j ACCEPT && iptables -A INPUT -m conntrack --ctstate INVALID -j DROP && iptables -F INPUT"),
    );
    f.holds(
        "LOG, limit, multiport, REJECT",
        m2("iptables -A FORWARD -p tcp -m multiport --dports 80,443 -m limit --limit 3/s -j LOG && iptables -A FORWARD -p tcp -j REJECT --reject-with tcp-reset && iptables -F FORWARD"),
    );
    f.holds(
        "iptables-legacy, on a kernel with or without the old tables",
        m2("iptables-legacy -A INPUT -p tcp --dport 81 -j DROP && iptables-legacy -S INPUT | grep 'dport 81' && iptables-legacy -F INPUT && iptables-legacy-save"),
    );
    f.holds_with(
        "ipv6",
        "ip6tables",
        m2("ip6tables -A INPUT -p ipv6-icmp -j ACCEPT && ip6tables -S INPUT | grep icmp && ip6tables -F INPUT"),
    );
    f.holds(
        "source NAT: m1 sees the router's address, not h's",
        m2("iptables -t nat -A POSTROUTING -o eth0 -s 192.168.7.0/24 -j MASQUERADE")
            .and_then(|_| h("(sleep 1; ping -c8 -i0.3 -W1 10.0.0.1) >/dev/null 2>&1 & true"))
            .and_then(|_| m1("timeout 10 tcpdump -c1 -ni eth0 'icmp[icmptype]=icmp-echo' 2>/dev/null | grep '10.0.0.2 > 10.0.0.1'")),
    );
    f.holds(
        "destination NAT: a port of the router is a service of h",
        h("(cd /etc && python3 -m http.server 8000 >/dev/null 2>&1 &)")
            .and_then(|_| m2("iptables -t nat -A PREROUTING -i eth0 -p tcp --dport 80 -j DNAT --to 192.168.7.2:8000"))
            .and_then(|_| soon(8, || m1("curl -fsS -m5 http://10.0.0.2/hostname | grep -x h"))),
    );
    let here = text(sh(
        "iptables-save 2>/dev/null; nft list ruleset 2>/dev/null; true",
    ));
    f.holds(
        "no rule of a machine is in this computer's firewall",
        here.and_then(|l| that(!l.contains("192.168.7."), l)),
    );
    f.tell(ctx)
}

// C-04 — the computer's AppArmor profiles go by the path of a program, also in a container: a
// machine's tcpdump, dnsmasq, named... must not be held to them. (Ubuntu has more of them at
// every release.) The profile of the package, which the machines inherit, is what frees them.
fn c_04(ctx: &mut Ctx) -> R {
    let s = ctx.launch_default()?;
    let mut f = Facts::default();
    new_project(&s, "tools.mar")?;
    play(&s, &format!("add machine m1 {BASE}"))?;
    boot(&s, &["m1"], &["m1"])?;
    let m1 = |line: &str| inside(&s, "m1", line);
    let enabled = std::fs::read_to_string("/sys/module/apparmor/parameters/enabled")
        .is_ok_and(|e| e.trim() == "Y");
    if enabled {
        let label = m1("tr -d '\\0' < /proc/self/attr/current")?;
        ctx.note(format!("AppArmor: a machine is `{}`", label.trim()));
        // a computer where only the sources are built has not the profile
        if sh("cat /sys/kernel/security/apparmor/profiles")?.contains("marionnet-container ") {
            f.holds(
                "a machine's programs have the package's profile",
                that(label.starts_with("marionnet-container"), label.trim()),
            );
        }
    } else {
        ctx.note("no AppArmor on this computer");
    }
    f.holds(
        "a signal ends tcpdump",
        m1("tcpdump -ni lo >/dev/null 2>&1 & p=$!; sleep 1; kill $p || exit 1; for i in 1 2 3 4 5 6 7 8 9 10; do kill -0 $p 2>/dev/null || exit 0; sleep 0.2; done; exit 1"),
    );
    f.holds(
        "tcpdump writes a capture in any folder",
        m1("mkdir -p /srv/x && cd /srv/x && (tcpdump -c1 -ni lo -w capture >/tmp/o 2>&1 & sleep 1; ping -c2 -i0.2 127.0.0.1 >/dev/null; sleep 1); cat /tmp/o; test -s capture && tcpdump -r capture"),
    );
    f.holds(
        "dnsmasq with a configuration of the student's",
        m1("mkdir -p /srv/y && printf 'port=5353\\nno-resolv\\naddress=/lab.test/10.9.8.7\\n' > /srv/y/d.conf && dnsmasq -C /srv/y/d.conf --pid-file=/srv/y/pid && dig +short +time=2 -p 5353 @127.0.0.1 lab.test | grep -x 10.9.8.7"),
    );
    f.holds(
        "named with a zone of the student's",
        m1("mkdir -p /srv/z && printf 'zone \"lab.test\" { type master; file \"/srv/z/db\"; };\\noptions { directory \"/srv/z\"; listen-on port 5300 { any; }; pid-file \"/srv/z/pid\"; recursion no; dnssec-validation no; };\\n' > /srv/z/named.conf && printf '$TTL 60\\n@ IN SOA ns root 1 60 60 60 60\\n@ IN NS ns\\nns IN A 10.1.1.1\\nwww IN A 10.4.5.6\\n' > /srv/z/db && chown -R bind /srv/z && named -u bind -c /srv/z/named.conf; sleep 1.5; dig +short +time=2 -p 5300 @127.0.0.1 www.lab.test | grep -x 10.4.5.6"),
    );
    f.holds(
        "ping by an ordinary user of the machine",
        m1("useradd -m tizio && su tizio -c 'ping -c1 -W1 127.0.0.1'"),
    );
    f.holds(
        "less, ssh-keygen, python3, man",
        m1("echo a | less -F && mkdir -p /srv/k && ssh-keygen -q -t ed25519 -N '' -f /srv/k/key && python3 -c 'print(1)' && man --version"),
    );
    f.tell(ctx)
}

/// What a layered disk could lose: each change, and the test that finds it.
const CHANGES: [(&str, &str, &str); 7] = [
    (
        "a folder of the image emptied, and filled again",
        "rm -rf /etc/apt && mkdir /etc/apt && echo x > /etc/apt/mine",
        "ls /etc/apt; [ \"$(ls /etc/apt)\" = mine ]",
    ),
    (
        "a file of the image removed",
        "rm /etc/issue",
        "ls /etc/issue; ! test -e /etc/issue",
    ),
    (
        "a file of another user's",
        // (its mode is set, not left to the umask: where the folders of the computer have a
        // default ACL, as GitHub's runners do, a new file in an image's folder follows that)
        "useradd -m caio && su caio -c 'echo t > /home/caio/f && chmod 640 /home/caio/f'",
        "stat -c %U:%a /home/caio/f | tee /dev/stderr | grep -x caio:640",
    ),
    (
        "a setuid program",
        "cp /bin/ping /root/ping && chmod 4755 /root/ping",
        "stat -c %a /root/ping | tee /dev/stderr | grep -x 4755",
    ),
    (
        "the capabilities of a program",
        "cp /bin/ping /root/ping2 && setcap cap_net_raw+ep /root/ping2",
        "getcap /root/ping2 | tee /dev/stderr | grep cap_net_raw",
    ),
    (
        "a symbolic link",
        "ln -s /etc/hostname /root/link",
        "readlink /root/link | tee /dev/stderr | grep -x /etc/hostname",
    ),
    ("a pipe", "mknod /root/pipe p", "test -p /root/pipe"),
];

// C-05 — the startup scripts and the disk: what a machine finds when it is switched on again.
fn c_05(ctx: &mut Ctx) -> R {
    let s = ctx.launch_default()?;
    let mut f = Facts::default();
    new_project(&s, "disk.mar")?;
    play(&s, &format!("add machine m1 {BASE}\nadd machine m2 {BASE}"))?;
    let leaves = write_work(&s, "leaves.rc", "echo from-the-script > /root/rc\nexit 3\n")?;
    let slow = write_work(
        &s,
        "slow.rc",
        "echo begun > /root/rc\nsleep 6\necho done >> /root/rc\n",
    )?;
    s.ok(&format!("rc-set m1 --from={leaves} --enable"))?;
    s.ok(&format!("rc-set m2 --from={slow} --enable"))?;
    boot(&s, &["m1", "m2"], &["m1", "m2"])?;
    let m1 = |line: &str| inside(&s, "m1", line);
    f.holds(
        "an `exit` in the startup script ends that script only",
        m1("grep -x from-the-script /root/rc && grep -w m1 /etc/hosts && test -e /run/marionnet-booted"),
    );
    f.holds(
        "a script that takes its time runs to its end",
        soon(15, || inside(&s, "m2", "grep -x done /root/rc")),
    );
    f.holds(
        "the files it makes are a plain Linux's, whatever the user's umask",
        m1("umask | tee /dev/stderr | grep -x 0022"),
    );
    for (what, change, _) in CHANGES {
        f.holds(what, m1(change));
    }
    let look = |f: &mut Facts, when: &str| {
        for (what, _, test) in CHANGES {
            f.holds(&format!("{when}: {what}"), m1(test));
        }
        f.holds(&format!("{when}: its name"), m1("hostname | grep -x m1"));
    };
    look(&mut f, "there");
    s.ok("poweroff m1")?;
    s.ok("wait m1 --state=off --timeout=60")?;
    boot(&s, &["m1"], &["m1"])?;
    look(&mut f, "after a power cut");
    // programs that write what they have when they are told to end, as a database does: one of
    // root, one of another user, one that is suspended
    let does = |by: &str, who: &str| {
        format!(
            "setsid {by} bash -c \"trap 'echo told > /srv/{who}; exit' TERM; echo begun > /srv/{who}; \
             while :; do sleep 0.1; done\" > /dev/null 2>&1 &"
        )
    };
    m1(&format!(
        "chmod 777 /srv; {} {} {} p=$!; sleep 1; kill -STOP $p; [ $(cat /srv/* | grep -c begun) = 3 ]",
        does("", "root"),
        does("runuser -u www-data --", "another"),
        does("", "suspended"),
    ))?;
    // the exit status of the request says nothing here: the machine goes away under it
    let _ = m1("echo again > /root/again; (sleep 1; poweroff) >/dev/null 2>&1 &");
    let t0 = Instant::now();
    f.holds(
        "`poweroff` typed in a machine ends it",
        s.ctl("wait m1 --state=off --timeout=60")
            .and_then(|r| that(r.ok(), r.raw)),
    );
    // its window has a shell in it, which does not end when it is told to
    let took = t0.elapsed();
    f.holds(
        "without the ten seconds given to a program that does not end",
        that(took < Duration::from_secs(10), format!("{took:?}")),
    );
    boot(&s, &["m1"], &["m1"])?;
    look(&mut f, "after a poweroff");
    f.holds(
        "what was written before it is on the disk",
        m1("grep -x again /root/again"),
    );
    f.holds(
        "every program was told to end, and had the time to write",
        m1("head /srv/*; [ $(cat /srv/* | grep -c told) = 3 ]"),
    );
    f.tell(ctx)
}

// C-06 — the windows: a terminal of a machine, and that of a router's daemon.
fn c_06(ctx: &mut Ctx) -> R {
    if sh("command -v xdotool").is_err() {
        return skip("xdotool is not installed: it is what looks at the windows");
    }
    let s = ctx.launch_default()?;
    let mut f = Facts::default();
    new_project(&s, "windows.mar")?;
    play(&s, &format!("add machine m1 {BASE}\nadd router r1"))?;
    s.ok("rc-set r1 --field=quagga_zebra --terminal")?;
    boot(&s, &["m1", "r1"], &["m1", "r1"])?;
    let window = |title: &str| {
        text(sh(&format!(
            "DISPLAY={} xdotool search --name '{title}' | head -1 | grep .",
            s.display
        )))
    };
    let shells = |many: &str| {
        inside(
            &s,
            "m1",
            &format!("[ \"$(ps -eo args | grep -c '[b]ash -l')\" = {many} ]"),
        )
    };
    f.holds("the window of m1", soon(10, || window("m1")));
    f.holds("a shell of m1 in it", soon(10, || shells("1")));
    f.holds(
        "the window closed, its shell goes, and the machine stays",
        window("m1")
            .and_then(|w| {
                text(sh(&format!(
                    "DISPLAY={} xdotool windowkill {}",
                    s.display,
                    w.trim()
                )))
            })
            .and_then(|_| soon(10, || shells("0"))),
    );
    f.holds(
        "the window of r1's zebra",
        soon(15, || window("Quagga terminal")),
    );
    if sh("command -v telnet").is_ok() {
        f.holds(
            "connected to the daemon",
            soon(15, || {
                inside(
                    &s,
                    "r1",
                    "ss -Htn state established '( dport = :2601 )' | grep 127.0.0.1",
                )
            }),
        );
    } else {
        ctx.note("no telnet on this computer: what is in the window is not checked");
    }
    f.tell(ctx)
}

// C-07 — many machines, and two Marionnets whose machines have the same names.
fn c_07(ctx: &mut Ctx) -> R {
    const MANY: usize = 20; // on two switches: one has 16 ports at most
    let s = ctx.launch(&LaunchOpts::default())?;
    let mut f = Facts::default();
    new_project(&s, "many.mar")?;
    let mut lines = vec![
        "add switch s0 --ports=16".to_string(),
        "add switch s1 --ports=16".to_string(),
        "connect between s0:port16 s1:port16 --crossover".to_string(),
    ];
    for i in 1..=MANY {
        lines.push(format!("add machine m{i} {BASE}"));
        lines.push(format!(
            "connect c{i} m{i}:eth0 s{}:port{}",
            i % 2,
            i.div_ceil(2)
        ));
        lines.push(format!("ifconfig-set m{i} eth0 ipv4-address 10.0.0.{i}/24"));
    }
    play(&s, &lines.join("\n"))?;
    let t0 = Instant::now();
    s.ok("start-all")?;
    s.ok("wait-all --state=on --timeout=120")?;
    let ready = soon(30, || {
        inside(&s, "m1", &format!("ping -c1 -W1 10.0.0.{MANY}"))
    });
    ctx.note(format!(
        "{MANY} machines in {:.0} s",
        t0.elapsed().as_secs_f64()
    ));
    f.holds("the first machine reaches the last", ready);

    let other = ctx.launch(&LaunchOpts::default())?;
    new_project(&other, "other.mar")?;
    play(
        &other,
        &format!(
            "add machine m1 {BASE}\nadd machine m2 {BASE}\nconnect c1 m1:eth0 m2:eth0 --crossover\n\
             ifconfig-set m1 eth0 ipv4-address 10.0.0.1/24\nifconfig-set m2 eth0 ipv4-address 10.0.0.2/24"
        ),
    )?;
    boot(&other, &["m1", "m2"], &["m1", "m2"])?;
    f.holds(
        "another Marionnet, its machines have the same names",
        inside(
            &other,
            "m1",
            "echo other > /root/whose; ping -c2 -i0.2 -W2 10.0.0.2",
        ),
    );
    f.holds(
        "each has its own",
        refused(inside(&s, "m1", "cat /root/whose")),
    );
    let machines: Vec<u32> = (1..=MANY)
        .map(|i| process_of(&s, &format!("m{i}")).map(|(p, _)| p))
        .collect::<Result<_, _>>()?;
    s.ok("poweroff-all")?;
    s.ok("wait-all --state=off --timeout=120")?;
    f.holds(
        "the machines of the first gone, those of the other stay",
        soon(5, || inside(&other, "m1", "ping -c1 -W1 10.0.0.2")),
    );
    let left = || {
        machines
            .iter()
            .filter(|p| {
                sh(&format!("pgrep -f '[m]arionnet-m[0-9]*-{p}$'"))
                    .is_ok_and(|o| !o.trim().is_empty())
            })
            .count()
    };
    wait_until(Duration::from_secs(20), || left() == 0);
    f.holds(
        "no container of the first is left",
        that(left() == 0, format!("{} are", left())),
    );
    f.tell(ctx)
}

// C-08 — the two kinds of machines, a User-Mode Linux guest and a container, in one network
// and in one project. It takes the original's small guests beside the containers, so a PC.
fn c_08(ctx: &mut Ctx) -> R {
    let s = ctx.launch_default()?;
    let mut f = Facts::default();
    let project = new_project(&s, "both.mar")?;
    // asked of the program directly: the session would put a container in its place
    let u1 = s.client.request("add machine u1 --distrib=guignol-18474")?;
    if !u1.ok() {
        return skip(
            "no User-Mode Linux guest beside the containers: `marionnet images fetch --only \
             guignol --only i386`, as the run user",
        );
    }
    play(
        &s,
        &format!(
            "add machine m1 {BASE}\nadd switch s1\nconnect c1 u1:eth0 s1:port1\n\
             connect c2 m1:eth0 s1:port2\nifconfig-set u1 eth0 ipv4-address 10.0.0.1/24\n\
             ifconfig-set m1 eth0 ipv4-address 10.0.0.2/24"
        ),
    )?;
    boot(&s, &["s1", "u1", "m1"], &["u1", "m1"])?;
    let kernel = text(sh("uname -r"))?;
    f.holds(
        "one has a kernel of its own, the other this computer's",
        inside(&s, "u1", "uname -r")
            .and_then(|u| Ok((u, inside(&s, "m1", "uname -r")?)))
            .and_then(|(u, m)| {
                let good = u.trim() == "6.12.95" && m.trim() == kernel.trim();
                that(good, format!("{} and {}", u.trim(), m.trim()))
            }),
    );
    f.holds("a ping", inside(&s, "u1", "ping -c2 -W5 10.0.0.2"));
    // a file each way: more than one segment of TCP, with the checksums each kernel leaves out
    const WEB: &str = "mkdir -p /root/web && cd /root/web && \
        dd if=/dev/urandom of=f bs=1000 count=2000 2>/dev/null && sync";
    let mut sums = vec![];
    for (vm, other, address, serve) in [
        ("u1", "m1", "10.0.0.1", "httpd -p 8000 -h /root/web"),
        (
            "m1",
            "u1",
            "10.0.0.2",
            "(nohup python3 -m http.server 8000 >/dev/null 2>&1 &)",
        ),
    ] {
        let sum = inside(&s, vm, &format!("{WEB} && {serve} && md5sum < f"))?;
        f.holds(
            &format!("a file of {vm} downloaded by {other}, whole"),
            soon(10, || {
                let line = format!("wget -q -O - http://{address}:8000/f | md5sum");
                let got = inside(&s, other, &line)?;
                that(got.trim() == sum.trim(), format!("{got} for {sum}"))
            }),
        );
        sums.push((vm, sum));
    }
    s.ok("shutdown-all")?;
    s.ok("wait-all --state=off --timeout=120")?;
    save(&s)?;
    s.ok("close --no-save")?;
    let (s, r) = open_fresh(ctx, &project)?;
    ensure!(r.ok(), "the project does not open: {}", r.raw);
    boot(&s, &["u1", "m1"], &["u1", "m1"])?;
    for (vm, sum) in sums {
        f.holds(
            &format!("the disk of {vm}, in the project saved and opened again"),
            inside(&s, vm, "md5sum < /root/web/f")
                .and_then(|got| that(got.trim() == sum.trim(), got)),
        );
    }
    f.tell(ctx)
}

// C-09 — what a machine leaves behind, in its shared folder and in its disk, and what it must
// not know: the files of its other users are in the saved project, and nothing of them is left
// outside it; the links that its root makes lead nowhere on this computer; the proxy of this
// computer, whose address often holds a password, stays out of it.
fn c_09(ctx: &mut Ctx) -> R {
    let mut o = LaunchOpts::default();
    for name in ["http_proxy", "https_proxy", "HTTP_PROXY", "NO_PROXY"] {
        let proxy = "http://someone:a-password@proxy.example:3128";
        o.extra_env.push((name.into(), proxy.into()));
    }
    let s = ctx.launch(&o)?;
    let mut f = Facts::default();
    let project = new_project(&s, "left.mar")?;
    play(&s, &format!("add machine m1 {BASE}"))?;
    boot(&s, &["m1"], &["m1"])?;
    let m1 = |line: &str| inside(&s, "m1", line);
    let off = |how: &str| {
        s.ok(&format!("{how} m1"))?;
        s.ok("wait m1 --state=off --timeout=60")
    };
    f.holds(
        "the proxy of this computer is not in a machine",
        m1("env; tr '\\0' '\\n' < /proc/1/environ; true")
            .and_then(|l| that(!l.to_lowercase().contains("proxy"), l)),
    );

    m1("cd /mnt/hostfs && mkdir -p site/private && echo page > site/private/index.html && chown -R www-data site && chmod -R go-rwx site")?;
    off("stop")?;
    let r = s.ctl("close --save")?;
    f.holds(
        "the project is saved, with a file of another user in the shared folder",
        that(r.ok(), r.raw).and_then(|_| {
            text(sh(&format!(
                "tar -xzOf '{}' --wildcards '*/site/private/index.html' | grep -x page",
                project.display()
            )))
        }),
    );
    let folders = s.dir.join("tmp").display().to_string();
    let left = text(sh(&format!("ls '{folders}'")));
    f.holds(
        "nothing is left of the project outside its file",
        left.and_then(|l| that(!l.contains("marionnet-"), l)),
    );

    // the files that Marionnet writes in the shared folder at every start: root puts a link in
    // the place of each one, and forbids to remove them
    s.ok(&format!("open {}", project.display()))?;
    boot(&s, &["m1"], &["m1"])?;
    let mut mine = vec![];
    for name in [
        "boot_parameters",
        "container-parameters",
        "marionnet-container-init",
        "marionnet-relay.rcfile",
    ] {
        let target = write_work(&s, name, "untouched\n")?;
        m1(&format!("ln -sfn {target} /mnt/hostfs/{name}"))?;
        mine.push(target);
    }
    m1("(sleep 1; chmod 555 /mnt/hostfs) >/dev/null 2>&1 &")?;
    let closed = format!("find '{folders}' -path '*/hostfs/m1' -perm 555 | grep .");
    text(soon(10, || text(sh(&closed))).map_err(Fault::Fail))?;
    off("poweroff")?;
    s.ok("start m1")?;
    f.holds(
        "a machine whose root has closed its shared folder starts again",
        soon(20, || {
            let r = s.ctl("exec m1 --timeout=2 -- true")?;
            that(r.ok(), r.raw)
        }),
    );
    for target in &mine {
        let now = std::fs::read_to_string(target)?;
        f.holds(
            "a link in the shared folder is not written through at the next start",
            that(now == "untouched\n", format!("{target} holds {now:?}")),
        );
    }

    // a project of others: its disk has a link to a folder of this computer, then a file in it
    off("poweroff")?;
    s.ok("close --save")?;
    let work = s.work().display().to_string();
    let user = &s.env().run_user;
    let project = project.display();
    sh(&format!(
        "set -e; cd '{work}'; install -d -o {user} target craft craft/a craft/b craft/b/out craft/p
         echo untouched > target/file; chown {user} target/file
         ln -s '{work}/target' craft/a/out; echo written > craft/b/out/file
         tar -C craft/a -cf craft/disk out; tar -C craft/b -rf craft/disk out/file
         tar -C craft/p -xzf '{project}'
         for d in craft/p/*/states/*.cow; do cat craft/disk > \"$d\"; done
         tar -C craft/p -czf '{project}' $(ls craft/p); chown {user} '{project}'"
    ))?;
    s.ok(&format!("open {project}"))?;
    s.ok("start m1")?;
    f.holds(
        "a disk that would write outside the machine is refused, and it is said",
        soon(20, || {
            let told = s.ctl("notifications")?.raw;
            that(told.contains("the saved disk cannot be unpacked"), told)
        }),
    );
    let now = sh(&format!("cd '{work}/target'; ls; cat file"))?;
    f.holds(
        "nothing of it is written on this computer",
        that(now == "file\nuntouched\n", now),
    );
    f.tell(ctx)
}

/// In place of `vde_plug2tap`: it stops the machine, then takes longer than a computer in good
/// health for everything.
const LATE_PLUG: &str = r#"#!/bin/bash
control=$(tr '\0' '\n' < /proc/$PPID/cmdline | sed -n 's/^control=//p')
kill -STOP "$(cat "$control/pid")"
sleep 12
exec vde_plug2tap "$@"
"#;

// C-10 — a computer that is very slow, or busy with many machines that start together: the
// network cards of a machine take seconds to come, and the machine comes to them more than a
// minute later. It starts all the same.
fn c_10(ctx: &mut Ctx) -> R {
    let programs = ctx.env.scratch.join("late-programs");
    std::fs::create_dir_all(&programs)?;
    for own in ["vde_switch", "wirefilter"] {
        let real = sh(&format!("command -v {own}"))?;
        let _ = std::os::unix::fs::symlink(real.trim(), programs.join(own));
    }
    let plug = programs.join("vde_plug2tap");
    std::fs::write(&plug, LATE_PLUG)?;
    sh(&format!("chmod 755 '{}'", plug.display()))?;
    let mut o = LaunchOpts::default();
    let prefix = format!("{}/", programs.display());
    o.extra_env.push(("MARIONNET_VDE_PREFIX".into(), prefix));
    let s = ctx.launch(&o)?;
    let mut f = Facts::default();
    new_project(&s, "late.mar")?;
    play(
        &s,
        &format!("add machine m1 {BASE}\nifconfig-set m1 eth0 ipv4-address 10.0.0.1/24"),
    )?;
    s.ok("start m1")?;
    s.ok("wait m1 --state=on --timeout=60")?;
    let (_, control) = process_of(&s, "m1")?;
    let of_its_own = |file: &str| {
        std::fs::read_to_string(Path::new(&control).join(file)).map_err(|e| {
            format!(
                "{file}: {e}; {}",
                s.ctl("notifications").map_or_else(|e| e, |r| r.raw)
            )
        })
    };
    f.holds(
        "network cards that take twelve seconds to come",
        soon(40, || {
            of_its_own("log").and_then(|l| that(l.contains("network cards plugged"), l))
        }),
    );
    std::thread::sleep(Duration::from_secs(65));
    f.holds(
        "a machine that comes to them a minute later",
        of_its_own("pid")
            .and_then(|p| text(sh(&format!("kill -CONT {}", p.trim()))))
            .and_then(|_| {
                let it_has = "ip -o addr show dev eth0 | grep 10.0.0.1/24";
                soon(2, || inside(&s, "m1", it_has))
            }),
    );
    f.tell(ctx)
}

/// In place of `podman`: with the trouble that the file `trouble` beside it says, when a machine
/// is to be created.
const TROUBLED_PODMAN: &str = r#"#!/bin/bash
real=$(PATH=${PATH#*:} command -v podman)
case "$(cat "${0%/*}/trouble") $1 $2" in
    "lost create "* | "lost image exists")
        echo 'time="2026-12-23T21:37:15Z" level=warning msg="\"/\" is not a shared mount"' >&2
        echo 'time="2026-12-23T21:37:15Z" level=error msg="invalid internal status, try resetting the pause process with \"podman system migrate\": cannot re-exec process to join the existing user namespace"' >&2
        exit 1 ;;
    "full create "*) echo "Error: creating container storage: no space left on device" >&2; exit 125 ;;
    "gone create "*) echo "Error: docker.io/kathara/base:latest: image not known" >&2; exit 125 ;;
    "gone image exists") exit 1 ;;
esac
exec "$real" "$@"
"#;

// C-11 — a machine that Podman does not create: the user is told why in Podman's words, and
// that the image is not on the computer only when it is not. With the trouble gone, it starts.
fn c_11(ctx: &mut Ctx) -> R {
    let programs = ctx.env.scratch.join("troubled-podman");
    std::fs::create_dir_all(&programs)?;
    let podman = programs.join("podman");
    std::fs::write(&podman, TROUBLED_PODMAN)?;
    sh(&format!("chmod 755 '{}'", podman.display()))?;
    let mut path = vec![programs.clone()];
    path.extend(ctx.env.oracle_path.iter().cloned());
    path.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    let mut o = LaunchOpts::default();
    let path = std::env::join_paths(path)?.to_string_lossy().into_owned();
    o.extra_env.push(("PATH".into(), path));
    let s = ctx.launch(&o)?;
    let mut f = Facts::default();
    new_project(&s, "troubled.mar")?;
    play(&s, &format!("add machine m1 {BASE}"))?;
    let missing = "is not on this computer: `marionnet images fetch kathara/base`";
    for (trouble, what, reason) in [
        (
            "lost",
            "a Podman that has lost its processes",
            "cannot create the machine: invalid internal status, try resetting the pause process \
             with \"podman system migrate\"",
        ),
        (
            "full",
            "a disk that is full",
            "cannot create the machine: creating container storage: no space left on device",
        ),
        ("gone", "an image that is not there", missing),
    ] {
        std::fs::write(programs.join("trouble"), trouble)?;
        let before = s.ok("notifications")?.json["notifications"].clone();
        let before = before.as_array().map_or(0, |a| a.len());
        s.ok("start m1")?;
        f.holds(
            &format!("{what}: the reason is told"),
            soon(60, || {
                let all = s.ok("notifications")?.json["notifications"].clone();
                let new = all.as_array().and_then(|a| a.get(before)).cloned();
                let told = new.ok_or("nothing is told")?["body"].clone();
                let told = told.as_str().unwrap_or_default();
                that(told.contains(reason), told)
            }),
        );
        s.ok("wait m1 --state=off --timeout=60")?;
    }
    std::fs::write(programs.join("trouble"), "none")?;
    s.ok("start m1")?;
    f.holds(
        "the trouble gone, the machine starts",
        soon(60, || inside(&s, "m1", "true")),
    );
    f.tell(ctx)
}

// C-12 — names longer than a computer's may be (63 letters), and the same up to there: the
// machines are two all the same, each with its disk, called as far as a computer can be.
fn c_12(ctx: &mut Ctx) -> R {
    let s = ctx.launch_default()?;
    let mut f = Facts::default();
    new_project(&s, "names.mar")?;
    let name = |end: &str| format!("{}{end}", "the_computer_of_".repeat(6));
    let (one, other) = (&name("one"), &name("another"));
    play(
        &s,
        &format!(
            "add machine {one} {BASE}\nadd machine {other} {BASE}\n\
             connect c1 {one}:eth0 {other}:eth0 --crossover\n\
             ifconfig-set {one} eth0 ipv4-address 10.0.0.1/24\n\
             ifconfig-set {other} eth0 ipv4-address 10.0.0.2/24"
        ),
    )?;
    boot(&s, &[one, other], &[one, other])?;
    for vm in [one, other] {
        let called = format!("hostname | grep -x {}", &vm[..63]);
        f.holds("the name, up to there", inside(&s, vm, &called));
    }
    f.holds(
        "one reaches the other",
        soon(20, || inside(&s, one, "ping -c 1 -w 2 10.0.0.2")),
    );
    inside(&s, one, "echo mine > /root/mine")?;
    f.holds(
        "each has its disk",
        refused(inside(&s, other, "cat /root/mine")),
    );
    s.ok(&format!("stop {one}"))?;
    s.ok(&format!("wait {one} --state=off --timeout=60"))?;
    f.holds("the other goes on", inside(&s, other, "true"));
    boot(&s, &[one], &[one])?;
    f.holds(
        "what was written is there again",
        inside(&s, one, "grep -x mine /root/mine"),
    );
    f.tell(ctx)
}

// C-13 — the switches that only their own images have, set up as the official labs of Kathará
// do (fixtures/labs/switches): P4 (BMv2: its control port wants a kernel with IPv6), and OpenFlow
// (Open vSwitch, a module of the kernel) with a POX controller.
fn c_13(ctx: &mut Ctx) -> R {
    let installed = ctx.env.containers_dir().unwrap_or_default();
    for image in ["bmv2", "sdn", "pox"] {
        if !installed.join(format!("machine-kathara-{image}")).is_file() {
            return skip(format!("kathara/{image} is not installed"));
        }
    }
    let s = ctx.launch_default()?;
    let mut f = Facts::default();
    let lab = s.work().join("switches");
    let ours = crate::env::harness_dir().join("fixtures/labs/switches");
    sh(&format!("cp -r '{}' '{}'", ours.display(), lab.display()))?;
    chown_tree(&lab, s.env());
    let (lab, project) = (lab.display(), s.work().join("switches.mar"));
    s.ok(&format!("import-kathara {lab} {}", project.display()))?;
    s.ok("start-all")?;
    s.ok("wait-all --state=on --timeout=300")?;
    let ping = |from: &str, to: &str| inside(&s, from, &format!("ping -c 1 -W 2 {to}"));
    if Path::new("/proc/sys/net/ipv6").is_dir() {
        f.holds(
            "the P4 switch forwards, by its program and its table",
            soon(60, || ping("h1", "10.0.0.2")),
        );
    } else {
        f.left_out.push("the P4 switch (no IPv6)".into());
    }
    f.holds(
        "the OpenFlow switch is set up",
        soon(60, || {
            inside(&s, "s2", "ovs-vsctl get-controller s2 | grep 20.0.1.4")
        }),
    );
    f.holds(
        "without its controller it forwards nothing",
        refused(ping("h3", "10.0.1.4")),
    );
    let pox = "python3.9 /pox/pox.py forwarding.l2_learning openflow.of_01 -port=6653";
    let start = format!("(setsid {pox} > /pox.log 2>&1 < /dev/null &)");
    f.holds("the controller starts", inside(&s, "controller", &start));
    let tries = if kernel_has("openvswitch") { 60 } else { 1 };
    f.holds_with(
        "openvswitch",
        "with it, it does",
        soon(tries, || ping("h3", "10.0.1.4")),
    );
    f.holds_with(
        "openvswitch",
        "by the rules that it receives",
        inside(&s, "s2", "ovs-ofctl dump-flows s2 | grep actions=output"),
    );
    f.tell(ctx)
}

const NEEDS: &[Need] = &[Need::Images, Need::NetAdmin];

const fn case(id: &'static str, title: &'static str, run: fn(&mut Ctx) -> R) -> Case {
    Case {
        id,
        level: Level::C,
        title,
        needs: NEEDS,
        timeout: Duration::from_secs(600),
        run,
    }
}

pub static CASES: &[Case] = &[
    case(
        "C-01",
        "a machine's root is an ordinary user of the computer",
        c_01,
    ),
    case(
        "C-02",
        "the network tools of a course: VLANs, bridges, tunnels, tc, routes, DHCP, IPv6",
        c_02,
    ),
    case(
        "C-03",
        "the firewall: filter, state, legacy tables, both NATs",
        c_03,
    ),
    case(
        "C-04",
        "the computer's AppArmor profiles do not reach a machine",
        c_04,
    ),
    case(
        "C-05",
        "startup scripts, and the disk after a power cut and a poweroff",
        c_05,
    ),
    case(
        "C-06",
        "the windows: a machine's terminal, a Quagga terminal",
        c_06,
    ),
    case(
        "C-07",
        "twenty machines, and two Marionnets with the same names",
        c_07,
    ),
    case(
        "C-08",
        "a User-Mode Linux guest and a container in one network, and in one project",
        c_08,
    ),
    case(
        "C-09",
        "what a machine leaves in its shared folder and in its disk, and what it must not know",
        c_09,
    ),
    case(
        "C-10",
        "a very slow computer: the network cards, and the machine, take their time",
        c_10,
    ),
    case(
        "C-11",
        "why Podman does not create a machine is told in its words",
        c_11,
    ),
    case(
        "C-12",
        "two machines whose names are longer than a computer's, and the same up to there",
        c_12,
    ),
    case(
        "C-13",
        "a P4 switch, and an OpenFlow switch with its controller, on Kathará's own images",
        c_13,
    ),
];
