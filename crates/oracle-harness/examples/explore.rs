#![allow(clippy::field_reassign_with_default)]
// Developer tool: play a command script against a fresh oracle session and print the replies
// (and the spy trace). Usage:
//   explore <script|-> [--l2] [--spy] [--fake-kernels k1,k2] [--real] [--keep] [--backend oracle|rust]
//           [--arg A]... [--env K=V]...
// Lines starting with `!sh ` are run by the shell (with $W = work dir, $S = session dir);
// `!sleep N` sleeps.
use oracle_harness::{env::Env, session::*};
use std::io::Read;
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let mut script = String::new();
    if a[0] == "-" {
        std::io::stdin().read_to_string(&mut script).unwrap();
    } else {
        script = std::fs::read_to_string(&a[0]).unwrap();
    }
    // --l2: the launch options of the L2 cases (spy, fake kernels, stubbed sudo)
    let mut o = if a.iter().any(|x| x == "--l2") {
        oracle_harness::cases::l2::l2_opts()
    } else {
        LaunchOpts::default()
    };
    o.spy = o.spy || a.iter().any(|x| x == "--spy");
    if let Some(i) = a.iter().position(|x| x == "--fake-kernels") {
        o.kernels = Kernels::Fake(a[i + 1].split(',').map(String::from).collect());
    }
    for (i, x) in a.iter().enumerate() {
        if x == "--arg" {
            o.extra_args.push(a[i + 1].clone());
        }
        // --env K=V: an extra variable of the session (e.g. a stubbed bridge script)
        if x == "--env" {
            if let Some((k, v)) = a[i + 1].split_once('=') {
                o.extra_env.push((k.to_string(), v.to_string()));
            }
        }
    }
    let env = Env::discover();
    let backend = match a.iter().position(|x| x == "--backend") {
        Some(i) => Backend::from_name(&a[i + 1]).unwrap(),
        None => Backend::Oracle,
    };
    let mut s = Session::launch(&env, &backend, &o).unwrap();
    s.keep = a.iter().any(|x| x == "--keep");
    let w = s.work().display().to_string();
    let sd = s.dir.display().to_string();
    for line in script
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        let line = line.replace("$W", &w).replace("$S", &sd);
        if let Some(c) = line.strip_prefix("!sh ") {
            let out = std::process::Command::new("bash")
                .arg("-c")
                .arg(c)
                .output()
                .unwrap();
            println!(
                "$ {c}\n{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        } else if let Some(n) = line.strip_prefix("!sleep ") {
            std::thread::sleep(std::time::Duration::from_secs_f64(n.parse().unwrap()));
        } else {
            match s.ctl(&line) {
                Ok(r) => println!("> {line}\n{}", r.raw),
                Err(e) => println!("> {line}\nERR {e}"),
            }
        }
    }
    if o.spy {
        println!("--- spy");
        print!(
            "{}",
            std::fs::read_to_string(s.spy_log()).unwrap_or_default()
        );
    }
    println!("--- session dir {}", sd);
}
