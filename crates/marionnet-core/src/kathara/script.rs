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
// forwards, no rp_filter, IPv6 off unless asked), every interface up (the relay leaves those
// without an address down), the files in place, /etc/hosts, the permissions Kathará gives,
// the environment, shared.startup, <device>.startup, the exec commands, /tmp/EOS. eth42, the
// management interface of Marionnet, is never touched.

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
    lab(&mut s, "if command -v systemctl >/dev/null 2>&1; then");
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
    lab(&mut s, "# Kathará's sysctls, then the device's");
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
    sys.extend(d.sysctls.iter().cloned());
    for x in &sys {
        lab(&mut s, &format!("sysctl -q -w {} 2>/dev/null", sq(x)));
    }
    lab(&mut s, "");
    lab(&mut s, "for i in $IFACES; do ip link set \"$i\" up; done");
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
    for c in &d.exec_commands {
        lab(&mut s, &format!("bash -c {}", sq(c)));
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
        "if command -v systemctl >/dev/null 2>&1; then\n\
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
    fn the_device_sysctls_come_after_kathara_s_and_eth42_is_left_alone() {
        let b = boot_sh(&dev());
        let fwd = b.find("net.ipv4.ip_forward=1").unwrap();
        let own = b.find("net.ipv4.ip_forward=0").unwrap();
        assert!(fwd < own, "the device's own sysctl wins");
        assert!(b.contains("IFACES=\"eth0 eth1\""));
        assert!(!b.contains("eth42"));
        assert!(b.contains("export A='it'\\''s'"));
        assert!(b.rfind("touch /tmp/EOS").unwrap() > b.find("startup.log").unwrap());
    }

    #[test]
    fn the_payload_is_wrapped_at_the_end() {
        let r = rc_script(&dev());
        let at = r.find("<<'MRN_KATHARA_PAYLOAD'\n").unwrap();
        assert!(r[at..].lines().skip(1).take(2).all(|l| l.len() <= 76));
        assert!(r.trim_end().ends_with("< /dev/null &"));
    }
}
