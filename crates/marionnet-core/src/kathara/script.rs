// The startup script of an imported Kathará device: what Kathará does when it starts a
// container (DockerMachine.STARTUP_COMMANDS, 3.9.0), done by a Marionnet guest at boot.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later
//
// The guest's relay `source`s a machine's startup script inside its own start function
// (uml/guest/marionnet-relay), as root, in bash: whatever the lab's scripts do (an `exit`, a
// daemon in the foreground) must not reach it. So the script only writes two files and starts
// the second one apart, as Kathará runs its startup commands detached:
//
//   /etc/marionnet-kathara/lab.tgz   the device's folder, the scripts, shared/ (base64 payload)
//   /etc/marionnet-kathara/boot.sh   the startup sequence, readable
//
// boot.sh, in Kathará's order: the image's own network services out of the way (trixie's
// systemd-networkd puts eth0 under DHCP), the host name, Kathará's sysctls (every device
// forwards, no rp_filter, IPv6 off unless asked) and those it gives each interface, every
// interface up (the relay leaves those without an address down), the files in place, /etc/hosts,
// the permissions Kathará gives, the environment, shared.startup, <device>.startup, the exec
// commands, /tmp/EOS. eth42, the interface Marionnet adds towards the host, loses its address
// before the lab's scripts run: a Kathará device has nothing like it, and the lab's routing
// daemons would announce its network (`redistribute connected`) to the whole lab. Marionnet's
// own channel to the guest (hostfs, mconsole) does not use it.

/// What the script of one device is made of.
pub struct Device<'a> {
    /// the name in the lab (the host name), and in the project
    pub kathara_name: &'a str,
    pub lab_name: &'a str,
    /// interfaces of the lab (eth0..), and the bridged one, if any (after them)
    pub interfaces: usize,
    pub bridged: Option<usize>,
    pub ipv6: bool,
    /// net.* sysctls of the device, as `key=value`
    pub sysctls: Vec<String>,
    pub envs: Vec<(String, String)>,
    pub exec_commands: Vec<String>,
    /// the files of the device (base64 of a tar.gz, or empty)
    pub payload_base64: String,
    /// the folder brought /etc/hosts itself
    pub has_hosts: bool,
}

/// Single-quote a string for bash.
pub fn sq(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Is this the sysctl of one interface (`net.ipv6.conf.eth0.accept_ra=2`)? Kathará gives those
/// to the interface when it adds it, after the container's own.
fn is_of_an_interface(sysctl: &str) -> bool {
    ["ipv4.conf", "ipv4.neigh", "ipv6.conf", "ipv6.neigh"]
        .iter()
        .any(|k| sysctl.starts_with(&format!("net.{k}.eth")))
}

/// The sysctls of a new interface of a Kathará device, but for the device's own (they follow).
/// In Marionnet the interfaces were there before the script, and the guest's system has been at
/// them: trixie puts `rp_filter=2` on each and `accept_ra=0` on eth0. IPv6 gives the `default`
/// values, the device's among them, only to interfaces made later; IPv4 to all.
fn sysctls_of_interface(i: usize, ipv6: bool, own: &[&String]) -> Vec<String> {
    let mut all = vec![format!("net.ipv4.conf.eth{i}.rp_filter=0")];
    if ipv6 {
        all.push(format!("net.ipv6.conf.eth{i}.accept_ra=1"));
        all.extend(
            own.iter()
                .filter_map(|x| x.strip_prefix("net.ipv6.conf.default."))
                .map(|x| format!("net.ipv6.conf.eth{i}.{x}")),
        );
        all.push(format!("net.ipv6.conf.eth{i}.disable_ipv6=0"));
        all.push(format!("net.ipv6.conf.eth{i}.forwarding=1"));
    } else {
        all.push(format!("net.ipv6.conf.eth{i}.disable_ipv6=1"));
    }
    all
}

/// The boot sequence (boot.sh).
pub fn boot_sh(d: &Device) -> String {
    let mut s = String::new();
    let lab = |s: &mut String, l: &str| {
        s.push_str(l);
        s.push('\n');
    };
    lab(&mut s, "#!/bin/bash");
    lab(
        &mut s,
        &format!(
            "# Kathará device {} of the lab {}, as Kathará would start it (marionnet-rs).",
            d.kathara_name, d.lab_name
        ),
    );
    lab(&mut s, "K=/etc/marionnet-kathara");
    let ifaces: Vec<String> = (0..d.interfaces + usize::from(d.bridged.is_some()))
        .map(|i| format!("eth{i}"))
        .collect();
    lab(&mut s, &format!("IFACES=\"{}\"", ifaces.join(" ")));
    lab(&mut s, "");
    lab(
        &mut s,
        "# the image's own network management, which Kathará's containers do not have",
    );
    lab(&mut s, "if [ -d /run/systemd/system ]; then");
    lab(&mut s, "  systemctl stop systemd-networkd-wait-online.service systemd-networkd.service systemd-networkd.socket >/dev/null 2>&1");
    lab(
        &mut s,
        "  systemctl mask systemd-networkd.service systemd-networkd.socket >/dev/null 2>&1",
    );
    lab(&mut s, "fi");
    lab(
        &mut s,
        "for i in $IFACES; do ip -4 addr flush dev \"$i\" 2>/dev/null; done",
    );
    lab(&mut s, "");
    lab(&mut s, &format!("hostname {}", sq(d.kathara_name)));
    lab(
        &mut s,
        &format!("echo {} > /etc/hostname", sq(d.kathara_name)),
    );
    lab(&mut s, "");
    let mut sys = vec![
        "net.ipv4.conf.all.rp_filter=0".to_string(),
        "net.ipv4.conf.default.rp_filter=0".into(),
        "net.ipv4.conf.lo.rp_filter=0".into(),
        "net.ipv4.ip_forward=1".into(),
        "net.ipv4.icmp_ratelimit=0".into(),
    ];
    if d.ipv6 {
        sys.extend([
            "net.ipv6.conf.all.forwarding=1".to_string(),
            "net.ipv6.conf.all.accept_ra=0".into(),
            "net.ipv6.icmp.ratelimit=0".into(),
            "net.ipv6.conf.default.disable_ipv6=0".into(),
            "net.ipv6.conf.all.disable_ipv6=0".into(),
        ]);
    } else {
        sys.extend([
            "net.ipv6.conf.default.disable_ipv6=1".to_string(),
            "net.ipv6.conf.all.disable_ipv6=1".into(),
            "net.ipv6.conf.default.forwarding=0".into(),
            "net.ipv6.conf.all.forwarding=0".into(),
        ]);
    }
    let (of_interfaces, own): (Vec<&String>, Vec<&String>) =
        d.sysctls.iter().partition(|x| is_of_an_interface(x));
    sys.extend(own.iter().map(|x| x.to_string()));
    for i in 0..d.interfaces {
        sys.extend(sysctls_of_interface(i, d.ipv6, &own));
    }
    sys.extend(of_interfaces.into_iter().cloned());
    if d.ipv6 {
        lab(
            &mut s,
            "# down and up again: new to IPv6, as Kathará's are, they look for a router",
        );
        lab(&mut s, "for i in $IFACES; do ip link set \"$i\" down; done");
    }
    lab(
        &mut s,
        "# Kathará's sysctls and the device's, then those of each interface",
    );
    for x in &sys {
        lab(&mut s, &format!("sysctl -q -w {} 2>/dev/null", sq(x)));
    }
    lab(&mut s, "");
    lab(&mut s, "for i in $IFACES; do ip link set \"$i\" up; done");
    lab(
        &mut s,
        "# Marionnet's interface towards the host: no address, so no route the lab could see",
    );
    lab(&mut s, "ip -4 addr flush dev eth42 2>/dev/null");
    if let Some(b) = d.bridged {
        lab(
            &mut s,
            "# the bridged interface: an address from the world gateway",
        );
        lab(
            &mut s,
            &format!("dhclient -nw eth{b} >/dev/null 2>&1 || dhcpcd -b eth{b} >/dev/null 2>&1"),
        );
    }
    lab(&mut s, "");
    lab(
        &mut s,
        "# the files: the device's folder over /, shared/ in /shared, the scripts in /hostlab",
    );
    lab(&mut s, "mkdir -p /hostlab /shared");
    lab(&mut s, "if [ -s $K/lab.tgz ]; then");
    lab(&mut s, "  tar xzf $K/lab.tgz -C /hostlab --no-same-owner");
    lab(
        &mut s,
        "  [ -d /hostlab/shared ] && cp -a /hostlab/shared/. /shared/ && rm -rf /hostlab/shared",
    );
    lab(
        &mut s,
        &format!(
            "  if [ -d /hostlab/{n} ]; then (cd /hostlab/{n} && tar c .) | (cd / && tar xhf - --no-same-owner --no-same-permissions); fi",
            n = d.kathara_name
        ),
    );
    lab(&mut s, "fi");
    if !d.has_hosts {
        lab(
            &mut s,
            "# Kathará's /etc/hosts, the device's folder bringing none",
        );
        lab(&mut s, "printf '127.0.0.1 localhost\\n::1 localhost\\n127.0.1.1 %s\\n' \"$(hostname)\" > /etc/hosts");
    }
    lab(
        &mut s,
        "if [ -d /var/www ]; then chmod -R 777 /var/www/* 2>/dev/null; fi",
    );
    lab(&mut s, "if [ -d /etc/quagga ]; then chown -R quagga:quagga /etc/quagga/ 2>/dev/null; chmod 640 /etc/quagga/* 2>/dev/null; fi");
    lab(&mut s, "if [ -d /etc/frr ]; then chown -R frr:frr /etc/frr/ 2>/dev/null; chmod 640 /etc/frr/* 2>/dev/null; fi");
    if !d.envs.is_empty() {
        lab(&mut s, "");
        for (k, v) in &d.envs {
            lab(&mut s, &format!("export {k}={}", sq(v)));
            lab(
                &mut s,
                &format!("echo {} >> /etc/environment", sq(&format!("{k}={v}"))),
            );
        }
    }
    lab(&mut s, "");
    lab(&mut s, "# the lab's scripts, with Kathará's logs");
    lab(&mut s, "cd /");
    lab(&mut s, "if [ -f /hostlab/shared.startup ]; then");
    lab(&mut s, "  chmod u+x /hostlab/shared.startup");
    lab(
        &mut s,
        "  sed -i '1s;^;set -x\\n\\n;' /hostlab/shared.startup",
    );
    lab(&mut s, "  /hostlab/shared.startup &> /var/log/shared.log");
    lab(&mut s, "fi");
    lab(
        &mut s,
        &format!("if [ -f /hostlab/{}.startup ]; then", d.kathara_name),
    );
    lab(
        &mut s,
        &format!("  chmod u+x /hostlab/{}.startup", d.kathara_name),
    );
    lab(
        &mut s,
        &format!(
            "  sed -i '1s;^;set -x\\n\\n;' /hostlab/{}.startup",
            d.kathara_name
        ),
    );
    lab(
        &mut s,
        &format!(
            "  /hostlab/{n}.startup &> /var/log/startup.log",
            n = d.kathara_name
        ),
    );
    lab(&mut s, "fi");
    if !d.exec_commands.is_empty() {
        // one shell for them all: what a command sets (a variable, the folder) is there for the next
        let commands: Vec<String> = d
            .exec_commands
            .iter()
            .map(|c| {
                format!(
                    "echo {} >> /var/log/startup.log\n{c}",
                    sq(&format!("++ {c}"))
                )
            })
            .collect();
        lab(&mut s, &format!("bash -c {}", sq(&commands.join("\n"))));
    }
    lab(&mut s, "touch /tmp/EOS");
    s
}

/// The shutdown hook: `<device>.shutdown` then `shared.shutdown`, when the guest is stopped
/// (Marionnet's Stop is a graceful shutdown; Power off, like `docker kill`, skips it).
pub fn shutdown_sh(kathara_name: &str) -> String {
    format!(
        "#!/bin/sh\n\
         # Kathará's shutdown commands (marionnet-rs)\n\
         if [ -f /hostlab/{n}.shutdown ]; then chmod u+x /hostlab/{n}.shutdown; /hostlab/{n}.shutdown; fi\n\
         if [ -f /hostlab/shared.shutdown ]; then chmod u+x /hostlab/shared.shutdown; /hostlab/shared.shutdown; fi\n\
         exit 0\n",
        n = kathara_name
    )
}

/// `systemctl` and `service` for a guest without systemd: what the lab's scripts ask of
/// Kathará's images (`systemctl start quagga` above all). Quagga as Debian starts it: the daemons
/// marked in /etc/quagga/daemons, each with its own configuration file, zebra first (guignol's
/// own init script would start every daemon that has a .conf, and the image has seven). Any
/// other unit: its /etc/init.d script, under its Debian name or the image's (bind9: named).
pub const SYSTEMCTL_SH: &str = r#"#!/bin/bash
# marionnet-kathara systemctl: systemctl and service on a guest without systemd, for the
# scripts of an imported Kathará lab (marionnet-rs). systemctl ACTION UNIT... | service UNIT ACTION
if [ "$(basename "$0")" = service ]; then
  [ $# -ge 2 ] || { echo "Usage: service UNIT ACTION" >&2; exit 1; }
  set -- "$2" "$1"
fi
action=$1; shift
quagga() {
  local d v order="zebra bgpd ripd ripngd ospfd ospf6d isisd"
  case $1 in
    start)
      mkdir -p /var/run/quagga /var/log/quagga /var/quagga
      chown quagga:quagga /var/run/quagga /var/log/quagga /var/quagga 2>/dev/null
      for d in $order; do
        v=$(sed -n "s/^[[:space:]]*$d=\([^[:space:]#]*\).*/\1/p" /etc/quagga/daemons 2>/dev/null | tail -n 1)
        case $v in ''|no) continue ;; esac
        [ -r /etc/quagga/$d.conf ] || { echo "$d: not started without config file"; continue; }
        command -v $d >/dev/null 2>&1 || continue
        pidof $d >/dev/null 2>&1 && continue
        $d -d -A 127.0.0.1 -f /etc/quagga/$d.conf -i /var/run/quagga/$d.pid -z /var/quagga/zserv.api
      done ;;
    stop) for d in $order; do killall $d 2>/dev/null; done; return 0 ;;
    restart|reload|force-reload) quagga stop; sleep 1; quagga start ;;
    status|is-active) pidof zebra >/dev/null 2>&1 ;;
    *) return 0 ;;
  esac
}
rc=0
case $action in
  daemon-reload|enable|disable|mask|unmask) exit 0 ;;
esac
for unit in "$@"; do
  u=${unit%.service}
  if [ "$u" = quagga ]; then quagga "$action" || rc=$?; continue; fi
  s=""
  for n in "$u" $(case $u in bind9) echo named ;; esac); do
    [ -x /etc/init.d/$n ] && { s=/etc/init.d/$n; break; }
  done
  if [ -z "$s" ]; then
    echo "Failed to $action $u.service: Unit $u.service not found." >&2
    rc=5; continue
  fi
  case $action in is-active) action=status ;; esac
  $s "$action" || rc=$?
done
exit $rc
"#;

/// The script the relay sources (the machine's startup script in the project).
pub fn rc_script(d: &Device) -> String {
    let mut s = String::new();
    s.push_str(&format!(
        "# Kathará lab \"{}\", device {}: imported by marionnet-rs.\n\
         # The lab's own files and scripts are in the payload at the end; they run as Kathará\n\
         # runs them, from /etc/marionnet-kathara/boot.sh, started apart (see its log in\n\
         # /var/log/marionnet-kathara.log; the lab's in /var/log/startup.log).\n",
        d.lab_name, d.kathara_name
    ));
    s.push_str("mkdir -p /etc/marionnet-kathara\n");
    s.push_str("cat > /etc/marionnet-kathara/boot.sh <<'MRN_KATHARA_BOOT'\n");
    s.push_str(&boot_sh(d));
    s.push_str("MRN_KATHARA_BOOT\n");
    s.push_str("cat > /etc/marionnet-kathara/shutdown.sh <<'MRN_KATHARA_SHUTDOWN'\n");
    s.push_str(&shutdown_sh(d.kathara_name));
    s.push_str("MRN_KATHARA_SHUTDOWN\n");
    s.push_str("chmod 755 /etc/marionnet-kathara/boot.sh /etc/marionnet-kathara/shutdown.sh\n");
    // the shutdown hook, for each init: systemd (trixie), sysv (wheezy), buildroot's rcK, which
    // calls the S??* scripts with `stop` in reverse order (guignol)
    s.push_str(
        "if [ -d /run/systemd/system ]; then\n\
         \x20 printf '[Unit]\\nDescription=Kathara shutdown commands\\nAfter=network.target\\n[Service]\\nType=oneshot\\nRemainAfterExit=yes\\nExecStart=/bin/true\\nExecStop=/etc/marionnet-kathara/shutdown.sh\\n[Install]\\nWantedBy=multi-user.target\\n' > /etc/systemd/system/marionnet-kathara-shutdown.service\n\
         \x20 systemctl daemon-reload >/dev/null 2>&1; systemctl start marionnet-kathara-shutdown.service >/dev/null 2>&1\n\
         elif [ -d /etc/rc0.d ]; then\n\
         \x20 ln -sf /etc/marionnet-kathara/shutdown.sh /etc/rc0.d/K01marionnet-kathara\n\
         \x20 ln -sf /etc/marionnet-kathara/shutdown.sh /etc/rc6.d/K01marionnet-kathara\n\
         elif [ -d /etc/init.d ]; then\n\
         \x20 printf '#!/bin/sh\\n[ \"$1\" = stop ] && /etc/marionnet-kathara/shutdown.sh\\nexit 0\\n' > /etc/init.d/S99marionnet-kathara\n\
         \x20 chmod 755 /etc/init.d/S99marionnet-kathara\n\
         fi\n",
    );
    // `systemctl start quagga` and the like, on a guest without systemd (guignol, wheezy):
    // Kathará's images answer them, so the lab's scripts use them
    s.push_str(
        "if [ ! -d /run/systemd/system ]; then\n\
         \x20 for t in /usr/bin/systemctl /usr/sbin/service; do\n\
         \x20   if [ ! -e $t ] || grep -q 'marionnet-kathara systemctl' $t 2>/dev/null; then\n\
         \x20     cat > $t <<'MRN_KATHARA_SYSTEMCTL'\n",
    );
    s.push_str(SYSTEMCTL_SH);
    s.push_str(
        "MRN_KATHARA_SYSTEMCTL\n\
         \x20     chmod 755 $t\n\
         \x20   fi\n\
         \x20 done\n\
         fi\n",
    );
    s.push_str(": > /etc/marionnet-kathara/lab.tgz\n");
    if !d.payload_base64.is_empty() {
        s.push_str("base64 -d > /etc/marionnet-kathara/lab.tgz <<'MRN_KATHARA_PAYLOAD'\n");
        for chunk in d.payload_base64.as_bytes().chunks(76) {
            s.push_str(std::str::from_utf8(chunk).unwrap());
            s.push('\n');
        }
        s.push_str("MRN_KATHARA_PAYLOAD\n");
    }
    s.push_str(
        "setsid nohup bash /etc/marionnet-kathara/boot.sh > /var/log/marionnet-kathara.log 2>&1 < /dev/null &\n",
    );
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev() -> Device<'static> {
        Device {
            kathara_name: "pc1",
            lab_name: "demo",
            interfaces: 2,
            bridged: None,
            ipv6: false,
            sysctls: vec!["net.ipv4.ip_forward=0".into()],
            envs: vec![("A".into(), "it's".into())],
            exec_commands: vec!["echo 'hi'".into()],
            payload_base64: "QUJD".repeat(40),
            has_hosts: false,
        }
    }

    #[test]
    fn the_scripts_parse_with_bash() {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in [
            ("rc", rc_script(&dev())),
            ("boot", boot_sh(&dev())),
            ("shutdown", shutdown_sh("pc1")),
            ("systemctl", SYSTEMCTL_SH.to_string()),
        ] {
            let p = dir.path().join(name);
            std::fs::write(&p, &text).unwrap();
            let ok = std::process::Command::new("bash")
                .arg("-n")
                .arg(&p)
                .status()
                .unwrap()
                .success();
            assert!(ok, "{name} does not parse:\n{text}");
        }
    }

    #[test]
    fn the_systemctl_shim_reads_debian_s_daemons_file() {
        // the line that picks a daemon's value, run on a daemons file of Kathara-Labs' kind
        let line = SYSTEMCTL_SH
            .lines()
            .find(|l| l.contains("v=$(sed"))
            .unwrap()
            .trim()
            .replace("/etc/quagga/daemons", "\"$F\"");
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("daemons");
        std::fs::write(
            &f,
            "# comment\nzebra=yes\nbgpd=no\n  ospfd=yes # spaces\nripd=5\nripd=no\n",
        )
        .unwrap();
        let out = std::process::Command::new("bash")
            .arg("-c")
            .arg(format!(
                "for d in zebra bgpd ospfd ripd isisd; do {line}; echo \"$d=$v\"; done"
            ))
            .env("F", &f)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "zebra=yes\nbgpd=no\nospfd=yes\nripd=no\nisisd=\n"
        );
    }

    #[test]
    fn the_device_sysctls_come_after_kathara_s_and_eth42_is_emptied() {
        let b = boot_sh(&dev());
        let fwd = b.find("net.ipv4.ip_forward=1").unwrap();
        let own = b.find("net.ipv4.ip_forward=0").unwrap();
        assert!(fwd < own, "the device's own sysctl wins");
        assert!(b.contains("IFACES=\"eth0 eth1\""));
        assert!(b.contains("ip -4 addr flush dev eth42"));
        assert!(!b.contains("IFACES=\"eth0 eth1 eth42"));
        assert!(b.contains("export A='it'\\''s'"));
        assert!(b.rfind("touch /tmp/EOS").unwrap() > b.find("startup.log").unwrap());
        // no IPv6 asked for: none, on any interface
        assert!(b.contains("net.ipv6.conf.eth1.disable_ipv6=1"));
        assert!(!b.contains("disable_ipv6=0") && !b.contains(" down;"));
    }

    #[test]
    fn the_interfaces_are_as_kathara_makes_them_then_as_the_device_wants_them() {
        let mut d = dev();
        d.ipv6 = true;
        d.sysctls = vec![
            "net.ipv6.conf.eth1.accept_ra=2".into(),
            "net.ipv6.conf.default.accept_ra=0".into(),
            "net.ipv6.conf.all.forwarding=0".into(),
        ];
        let b = boot_sh(&d);
        let set: Vec<&str> = b
            .lines()
            .filter_map(|l| l.strip_prefix("sysctl -q -w '")?.split('\'').next())
            .collect();
        let last = |k: &str| {
            let of_k = |x: &&&str| x.strip_prefix(k).is_some_and(|v| v.starts_with('='));
            set.iter().rfind(of_k).copied().unwrap_or_default()
        };
        // the container is as the device wants it, but each interface is told to forward
        assert_eq!(
            last("net.ipv6.conf.all.forwarding"),
            "net.ipv6.conf.all.forwarding=0"
        );
        for i in ["eth0", "eth1"] {
            assert!(set.contains(&format!("net.ipv4.conf.{i}.rp_filter=0").as_str()));
            for v in ["forwarding=1", "disable_ipv6=0"] {
                let whole = format!("net.ipv6.conf.{i}.{v}");
                assert_eq!(last(whole.split('=').next().unwrap()), whole);
            }
        }
        // the device's default is what a new interface has; what it says of one comes last
        assert_eq!(
            last("net.ipv6.conf.eth0.accept_ra"),
            "net.ipv6.conf.eth0.accept_ra=0"
        );
        assert_eq!(
            last("net.ipv6.conf.eth1.accept_ra"),
            "net.ipv6.conf.eth1.accept_ra=2"
        );
        // while they are down, then up
        let at = |x: &str| b.find(x).unwrap();
        assert!(at("\"$i\" down") < at("sysctl -q"));
        assert!(b.rfind("sysctl -q").unwrap() < at("\"$i\" up"));
    }

    #[test]
    fn the_payload_is_wrapped_at_the_end() {
        let r = rc_script(&dev());
        let at = r.find("<<'MRN_KATHARA_PAYLOAD'\n").unwrap();
        assert!(r[at..].lines().skip(1).take(2).all(|l| l.len() <= 76));
        assert!(r.trim_end().ends_with("< /dev/null &"));
    }
}
