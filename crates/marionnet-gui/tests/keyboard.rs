// The keys that build the network, pressed on a real keyboard: each adds what it says in the
// Topology view, and none does anything in another view, in a field, a dialog or a menu, or
// while something is being dragged; the cables, with the keyboard and a real pointer.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Own `main` (`harness = false`, GTK on one thread). The keys are `xdotool`'s: they would go to
//! whatever window has the keyboard, so the test has a display of its own, an `Xvfb` that ends
//! with it. Like the other tests of the window it is skipped where there is no display; without
//! one of the two programs too, but on GitHub that is a failure.

use adw::prelude::*;
use gtk::{gio, glib};
use marionnet_core::control::Server;
use marionnet_core::inventory::Inventory;
use marionnet_core::project::State;
use marionnet_gui::app::TOPOLOGY_SHORTCUTS;
use marionnet_gui::canvas::Tool;
use marionnet_gui::link::CoreLink;
use marionnet_gui::ui::Ui;
use std::cell::{Cell, RefCell};
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

type R<T = ()> = Result<T, String>;

async fn until(what: &str, cond: impl Fn() -> bool) -> R {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(15) {
        if cond() {
            return Ok(());
        }
        glib::timeout_future(Duration::from_millis(20)).await;
    }
    Err(format!("timed out waiting for: {what}"))
}

/// `wrong` is what is wrong, if it is not so.
fn check(wrong: &str, right: bool) -> R {
    right.then_some(()).ok_or_else(|| wrong.to_string())
}

/// Every widget under this one.
fn all_under(w: &gtk::Widget) -> Vec<gtk::Widget> {
    let mut all = vec![w.clone()];
    let mut next = 0;
    while next < all.len() {
        let mut child = all[next].first_child();
        while let Some(c) = child {
            child = c.next_sibling();
            all.push(c);
        }
        next += 1;
    }
    all
}

const THE_WINDOW: &str = "search --sync --onlyvisible --name Marionnet";

/// Who sits at the keyboard.
struct Person {
    ui: Rc<Ui>,
    /// The presses the window has heard of, with their repetitions.
    presses: Rc<Cell<u32>>,
}

impl Person {
    async fn sit(ui: Rc<Ui>) -> R<Person> {
        let presses = Rc::new(Cell::new(0));
        let ears = gtk::EventControllerKey::new();
        ears.set_propagation_phase(gtk::PropagationPhase::Capture);
        let p = presses.clone();
        ears.connect_key_pressed(move |_, _, _, _| {
            p.set(p.get() + 1);
            glib::Propagation::Proceed
        });
        ui.window.add_controller(ears);
        let me = Person { ui, presses };
        until("the window", || me.ui.window.is_mapped()).await?;
        me.does(&format!("{THE_WINDOW} windowfocus")).await?;
        let active = || me.ui.window.is_active();
        until("the keyboard on the window", active).await?;
        Ok(me)
    }

    /// `xdotool` with these words; the window has heard them.
    async fn hands(&self, words: &str) -> R {
        let line: Vec<&std::ffi::OsStr> = ["xdotool"]
            .into_iter()
            .chain(words.split(' '))
            .map(AsRef::as_ref)
            .collect();
        let hands = gio::Subprocess::newv(&line, gio::SubprocessFlags::STDOUT_SILENCE)
            .map_err(|e| format!("xdotool: {e}"))?;
        let done = hands.wait_check_future().await;
        done.map_err(|e| format!("xdotool {words}: {e}"))?;
        WidgetExt::display(&self.ui.window).sync();
        glib::timeout_future_with_priority(glib::Priority::LOW, Duration::ZERO).await;
        Ok(())
    }

    /// The same, and all that follows from it: what was asked of the core is done.
    async fn does(&self, words: &str) -> R {
        self.hands(words).await?;
        for _ in 0..3 {
            self.ui.link.with_server(|_| ()).await;
            glib::timeout_future_with_priority(glib::Priority::LOW, Duration::ZERO).await;
        }
        Ok(())
    }

    /// Press these keys, one after the other, without a pause.
    async fn keys(&self, keys: &str) -> R {
        self.does(&format!("key --delay 0 {keys}")).await
    }

    /// The components and the cables of the network.
    async fn network(&self) -> (Vec<String>, Vec<String>) {
        let read = |st: &State| {
            let nodes = st.net.nodes.iter().map(|n| n.name.clone());
            let cables = st.net.cables.iter().map(|c| c.name.clone());
            (nodes.collect(), cables.collect())
        };
        self.ui.link.read_state(read).await.unwrap_or_default()
    }

    /// The components and the cables that these keys add, all pressed before the core does
    /// anything of what they ask. What is drawn is what there is.
    async fn adds(&self, keys: &str) -> R<(Vec<String>, Vec<String>)> {
        let before = self.network().await;
        let (pressed, busy) = std::sync::mpsc::channel::<()>();
        let link = self.ui.link.clone();
        glib::spawn_future_local(async move {
            link.with_server(move |_| busy.recv().is_ok()).await;
        });
        self.hands(&format!("key --delay 0 {keys}")).await?;
        drop(pressed);
        self.does("version").await?;
        let after = self.network().await;
        until("the drawing of the network", || {
            let m = self.ui.canvas.model();
            (m.nodes.len(), m.cables.len()) == (after.0.len(), after.1.len())
        })
        .await?;
        let new = |now: Vec<String>, then: Vec<String>| -> Vec<String> {
            now.into_iter().filter(|n| !then.contains(n)).collect()
        };
        Ok((new(after.0, before.0), new(after.1, before.1)))
    }

    /// None of the keys does anything here.
    async fn nothing(&self, place: &str) -> R {
        let now = async || {
            let c = &self.ui.canvas;
            let network = self.network().await;
            (network, c.places(), c.model().selection, c.tool())
        };
        let before = now().await;
        for (action, keys, _, _) in TOPOLOGY_SHORTCUTS {
            self.keys(&spoken(keys[0])).await?;
            let same = now().await == before && self.ui.project().active;
            check(&format!("{place}, {} is {action}", keys[0]), same)?;
        }
        Ok(())
    }

    /// Where a component is, in the window.
    fn place_of(&self, name: &str) -> R<(i32, i32)> {
        let (m, window) = (self.ui.canvas.model(), &self.ui.window);
        let n = m.node(name).ok_or_else(|| format!("no {name}"))?;
        let at = m.to_screen(n.pos);
        let at = gtk::graphene::Point::new(at.0 as f32, at.1 as f32);
        let at = self.ui.canvas.area.compute_point(window, &at);
        let (at, off) = (at.ok_or("no drawing")?, window.surface_transform());
        let (x, y) = (f64::from(at.x()) + off.0, f64::from(at.y()) + off.1);
        Ok((x.round() as i32, y.round() as i32))
    }

    async fn points_to(&self, name: &str) -> R {
        // (what was clicked opens its panel a moment later, and the view goes aside)
        self.ui.canvas.let_go().await;
        for _ in 0..50 {
            let (x, y) = self.place_of(name)?;
            let at = format!("mousemove --window %1 {x} {y}");
            self.does(&format!("{THE_WINDOW} {at}")).await?;
            glib::timeout_future(Duration::from_millis(150)).await;
            if self.place_of(name)? == (x, y) {
                return Ok(());
            }
        }
        Err(format!("{name} does not stay still"))
    }

    async fn clicks(&self, name: &str) -> R {
        self.points_to(name).await?;
        self.does("click 1").await
    }

    /// A new project, empty.
    async fn begins(&self, file: &Path) -> R {
        self.ui.set_answer(Some("discard"));
        let to = file.display().to_string();
        WidgetExt::activate_action(&self.ui.window, "win.new-at", Some(&to.to_variant()))
            .map_err(|e| e.to_string())?;
        until("a new project", || {
            self.ui.project().file.as_deref() == Some(file)
                && self.ui.canvas.model().nodes.is_empty()
        })
        .await?;
        self.ui.set_answer(None);
        Ok(())
    }

    /// Ask the core.
    async fn asks(&self, line: &str) -> R {
        let r = self.ui.link.request(line.to_string()).await;
        check(&format!("{line}: {r}"), r["ok"] == true)?;
        until("what was asked, drawn", || {
            self.ui.all_placed() && self.ui.canvas.draws(line.split(' ').nth(2).unwrap_or(""))
        })
        .await
    }

    fn selected(&self) -> Vec<String> {
        self.ui.canvas.model().selection.into_iter().collect()
    }

    /// All the text of a field, copied with the keyboard, is this.
    async fn copies(&self, text: &str) -> R {
        let clipboard = WidgetExt::display(&self.ui.window).clipboard();
        clipboard.set_text("before");
        self.keys("ctrl+a ctrl+c").await?;
        let copied = clipboard.read_text_future().await;
        let copied = copied.map_err(|e| e.to_string())?.unwrap_or_default();
        let at = GtkWindowExt::focus(&self.ui.window).map(|w| w.type_());
        check(
            &format!("Ctrl+C in {at:?} copied {copied:?}"),
            copied == text,
        )
    }
}

/// `<Ctrl><Shift>a`, as `xdotool` writes it.
fn spoken(key: &str) -> String {
    key.replace("<Ctrl>", "ctrl+").replace("<Shift>", "shift+")
}

/// No two components on each other.
fn all_apart(ui: &Ui) -> R {
    let nodes = ui.canvas.model().nodes;
    for (i, a) in nodes.iter().enumerate() {
        for b in &nodes[i + 1..] {
            let far = (a.pos.0 - b.pos.0).abs().max((a.pos.1 - b.pos.1).abs());
            check(
                &format!("{} is on {}: {:?} {:?}", a.name, b.name, a.pos, b.pos),
                far > 60.0,
            )?;
        }
    }
    Ok(())
}

/// Every kind, by its key, wherever the keyboard is in the view; at once, held, in capitals.
async fn components(p: &Person, dir: &Path) -> R {
    let ui = &p.ui;
    p.keys("ctrl+h ctrl+c ctrl+w").await?;
    let still = !ui.project().active && ui.canvas.tool() == Tool::Off;
    check("a key does something when there is no project", still)?;
    p.begins(&dir.join("kinds.mar")).await?;

    let buttons = all_under(ui.window.upcast_ref());
    let button = |tip: &str| {
        let tip = tip.to_string();
        let mut b = buttons.iter();
        let b = b.find(|w| w.tooltip_text().is_some_and(|t| t.starts_with(&tip)));
        b.cloned().ok_or_else(|| format!("no button {tip:?}"))
    };
    let places = [
        ("the drawing", Some(ui.canvas.area.clone().upcast())),
        ("the dock", Some(button("Add a hub")?)),
        ("the title bar", Some(button("Main menu")?)),
        ("nowhere", None),
    ];
    let mut places = places.iter().cycle();
    for d in marionnet_core::registry::all() {
        let (place, w) = places.next().ok_or("no place")?;
        GtkWindowExt::set_focus(&ui.window, w.as_ref());
        let action = format!("win.add-node::{}", d.key);
        let key = marionnet_gui::app::key_of(&action).ok_or("no key")?;
        let (nodes, cables) = p.adds(&spoken(key)).await?;
        let what = format!("{key} from {place}: {nodes:?}");
        check(&what, nodes.len() == 1 && cables.is_empty())?;
        let m = ui.canvas.model();
        check(&what, m.node(&nodes[0]).map(|n| n.kind) == Some(d.kind))?;
        check(&format!("{what}, not selected"), p.selected() == nodes)?;
        let here = ui.canvas.area.has_focus();
        check(&format!("{what}: the keyboard is elsewhere"), here)?;
    }
    all_apart(ui)?;

    // faster than the core is
    let (nodes, _) = p.adds("ctrl+h ctrl+w ctrl+h ctrl+h ctrl+r").await?;
    let first: String = nodes.iter().filter_map(|n| n.chars().next()).collect();
    check(&format!("five keys at once: {nodes:?}"), first == "mSmmR")?;
    all_apart(ui)?;

    // held: the display repeats it
    let before = (p.network().await.0.len(), p.presses.get());
    p.does("keydown ctrl keydown h").await?;
    until("a key that repeats", || p.presses.get() > before.1 + 8).await?;
    p.does("keyup h keyup ctrl").await?;
    let more = p.network().await.0.len() - before.0;
    check(&format!("a key held adds {more}"), more == 1)?;
    let again = p.adds("ctrl+h").await?.0;
    check(
        "let go and pressed again, it does nothing",
        again.len() == 1,
    )?;

    p.keys("Caps_Lock").await?;
    let capitals = p.adds("ctrl+w").await?.0;
    p.keys("Caps_Lock").await?;
    check("with Caps Lock nothing is added", capitals.len() == 1)
}

/// Where the keys have to do nothing, or what they do everywhere else.
async fn elsewhere(p: &Person, dir: &Path) -> R {
    let ui = &p.ui;
    p.begins(&dir.join("elsewhere.mar")).await?;
    let one = p.adds("ctrl+w").await?.0;
    for view in ["interfaces", "defects", "snapshots", "documents"] {
        ui.show_view(view);
        p.nothing(&format!("in the view {view}")).await?;
    }
    ui.show_view("topology");
    ui.canvas.area.grab_focus();

    // a dialog, with buttons only or with a text, which is copied (Ctrl+U erases it: GTK's)
    let has_it = |d: adw::Dialog| {
        let focus = GtkWindowExt::focus(&ui.window);
        focus.is_some_and(|w| w.is_ancestor(&d))
    };
    let dialogs = [
        ("Delete", "question"),
        ("F2", "text"),
        ("ctrl+comma", "preferences"),
    ];
    for (key, what) in dialogs {
        p.keys(key).await?;
        let open = || ui.window.visible_dialog().is_some_and(has_it);
        until(&format!("the {what}"), open).await?;
        if key == "F2" {
            p.copies(&one[0]).await?;
        }
        p.nothing(&format!("with the {what} open")).await?;
        // as it is while one opens: nobody has the keyboard
        GtkWindowExt::set_focus(&ui.window, None::<&gtk::Widget>);
        p.nothing(&format!("with the {what} opening")).await?;
        let there = ui.window.visible_dialog();
        check("it is gone", there.is_some())?;
        there.map(|d| d.child_focus(gtk::DirectionType::TabForward));
        p.keys("Escape").await?;
        let closed = || ui.window.visible_dialog().is_none();
        until(&format!("no {what}"), closed).await?;
    }

    // a field of the panel, while it is being written
    until("the panel", || {
        all_under(ui.window.upcast_ref())
            .iter()
            .any(|w| w.is::<adw::EntryRow>() && w.is_mapped())
    })
    .await?;
    let row = all_under(ui.window.upcast_ref()).into_iter();
    let row = row.filter_map(|w| w.downcast::<adw::EntryRow>().ok());
    let row = row
        .into_iter()
        .find(|w| w.is_mapped() && w.text() == one[0]);
    row.ok_or("no field")?.grab_focus();
    p.copies(&one[0]).await?;
    p.nothing("in a field").await?;
    ui.canvas.area.grab_focus();

    // a menu keeps its keys
    p.keys("F10").await?;
    let menu = || {
        all_under(ui.window.upcast_ref())
            .iter()
            .any(|w| w.is::<gtk::Popover>() && w.is_mapped())
    };
    until("the main menu", menu).await?;
    p.nothing("with a menu open").await?;
    p.keys("Escape").await?;
    until("no menu", || !menu()).await?;

    // while a component is being dragged
    p.points_to(&one[0]).await?;
    p.does("mousedown 1").await?;
    let r = p.nothing("while something is dragged").await;
    p.does("mouseup 1").await?;
    r?;
    let then = p.adds("ctrl+w").await?.0;
    check("let go, the keys do nothing", then.len() == 1)
}

/// Ctrl+C: a cable between the two that are selected, or from the selected one to the next
/// clicked, or between two that are clicked; nothing is asked. And the tool that stays.
async fn cables(p: &Person, dir: &Path) -> R {
    let ui = &p.ui;
    p.begins(&dir.join("cables.mar")).await?;
    for line in ["machine m1", "machine m2", "machine m3", "switch S1"] {
        p.asks(&format!("add {line}")).await?;
    }
    let ends = |name: &str| {
        let m = ui.canvas.model();
        let c = m.cables.iter().find(|c| c.name == name).cloned();
        c.map(|c| (c.left.0, c.right.0, c.correct))
    };
    let joins = |name: &str, a: &str, b: &str| {
        let right = [(a, b), (b, a)].map(|(a, b)| Some((a.into(), b.into(), true)));
        check(
            &format!("{name}: {:?}, not {a}–{b}", ends(name)),
            right.contains(&ends(name)),
        )
    };
    let tool = |wrong: &str, tool: Tool| check(wrong, ui.canvas.tool() == tool);
    // two
    ui.canvas.select(&["S1", "m1"]);
    let (_, new) = p.adds("ctrl+c").await?;
    check(&format!("between the two selected: {new:?}"), new == ["d1"])?;
    joins("d1", "S1", "m1")?;
    let chosen = ui.canvas.model().selected_cable;
    let is_chosen = chosen.as_deref() == Some("d1");
    check("the new cable is not selected", is_chosen)?;
    // once more: not a second one between the same two, but one to draw, which is given up
    let new = p.adds("ctrl+c").await?.1;
    check("a second cable between the two", new.is_empty())?;
    tool("the key does not begin a cable", Tool::OneCable)?;
    p.keys("Escape").await?;
    tool("Escape does not give it up", Tool::Off)?;
    p.keys("ctrl+c ctrl+c").await?;
    tool("the key does not give it up", Tool::Off)?;
    // one, and a click: a star, whose middle is chosen once
    p.clicks("S1").await?;
    for (machine, cable) in [("m2", "d2"), ("m3", "d3")] {
        p.keys("ctrl+c").await?;
        let from = ui.canvas.wire_from();
        check(&format!("from {from:?}"), from.as_deref() == Some("S1"))?;
        p.points_to(machine).await?;
        let line = ui.canvas.wire().is_some();
        check("no line follows the pointer", line)?;
        p.does("click 1").await?;
        until(&format!("the cable to {machine}"), || ends(cable).is_some()).await?;
        joins(cable, "S1", machine)?;
        tool("after its cable the tool stays", Tool::Off)?;
        check("S1 is no more selected", p.selected() == ["S1"])?;
    }
    // no port is left
    for chosen in [&["m1"][..], &["m1", "S1"]] {
        ui.canvas.select(chosen);
        let heard = ui.toasts_shown().len();
        p.keys("ctrl+c").await?;
        let said = ui.toasts_shown().split_off(heard);
        check(
            &format!("no port: {said:?}"),
            said == ["m1 has no free port"],
        )?;
        tool("a cable begins where no port is left", Tool::Off)?;
    }
    // none, and two clicks
    p.asks("add machine m4").await?;
    p.asks("add machine m5").await?;
    p.keys("Escape ctrl+0 ctrl+c").await?;
    let nowhere = || ui.canvas.wire_from().is_none();
    check("it begins somewhere", nowhere())?;
    p.clicks("m4").await?;
    check("it does not begin where it is clicked", !nowhere())?;
    p.clicks("m5").await?;
    until("the cable of two clicks", || ends("c1").is_some()).await?;
    joins("c1", "m4", "m5")?;
    tool("after its cable the tool stays", Tool::Off)?;
    // from what was added just before, however fast; and from nothing, when it is gone
    let (new, _) = p.adds("ctrl+w ctrl+c").await?;
    let from = ui.canvas.wire_from();
    let fast = from.is_some() && from.as_ref() == new.first();
    check(&format!("{new:?} was added, it begins at {from:?}"), fast)?;
    ui.set_answer(Some("ok"));
    p.keys("Delete").await?;
    let gone = || ui.canvas.model().node(&new[0]).is_none();
    until("the switch deleted", gone).await?;
    ui.set_answer(None);
    check("it begins at what is gone", nowhere())?;
    p.keys("Escape").await?;

    // the tool that stays: two clicks here too
    p.asks("add machine m6").await?;
    p.asks("add machine m7").await?;
    p.keys("Escape ctrl+0 ctrl+k").await?;
    tool("no tool for many cables", Tool::Cables)?;
    p.clicks("m6").await?;
    p.clicks("m7").await?;
    until("the cable of the tool", || ends("c2").is_some()).await?;
    joins("c2", "m6", "m7")?;
    tool("it is for one cable", Tool::Cables)?;
    p.keys("Escape").await?;
    tool("Escape does not leave it", Tool::Off)
}

/// Ctrl+W adds a switch: what closes the project is another key.
async fn closing(p: &Person, dir: &Path) -> R {
    let ui = &p.ui;
    p.begins(&dir.join("closing.mar")).await?;
    let new = p.adds("ctrl+w").await?.0;
    check("no switch", new == ["S1"])?;
    check("Ctrl+W closes the project", ui.project().active)?;
    p.keys("Escape ctrl+c").await?;
    let on = ui.canvas.tool() == Tool::OneCable;
    check("no cable begins", on)?;
    ui.set_answer(Some("discard"));
    p.keys("ctrl+shift+w").await?;
    until("the project closed", || !ui.project().active).await?;
    let off = ui.canvas.tool() == Tool::Off;
    check("the cable is not given up", off)
}

/// A display with nobody else at it, which ends with this program.
fn own_display() -> R<String> {
    let mut x = Command::new("Xvfb")
        .args(["-displayfd", "1", "-screen", "0", "1280x1024x24"])
        .args(["-nolisten", "tcp", "-terminate"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Xvfb: {e}"))?;
    let mut number = String::new();
    let says = x.stdout.take().ok_or("Xvfb is mute")?;
    let read = std::io::BufReader::new(says).read_line(&mut number);
    match read {
        Ok(n) if n > 0 => Ok(format!(":{}", number.trim())),
        _ => Err("Xvfb gives no display".into()),
    }
}

fn main() {
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        eprintln!("keyboard: skipped (no display; run under xvfb-run)");
        return;
    }
    let images = std::env::var("MRN_IMAGES")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/opt/oracle/images/share/marionnet"));
    if !images.join("filesystems").is_dir() {
        eprintln!("keyboard: skipped (no images; set MRN_IMAGES, e.g. to the image skeleton)");
        return;
    }
    let hands = Command::new("xdotool").arg("version").output();
    let own = match hands {
        Ok(_) => own_display(),
        Err(e) => Err(format!("xdotool: {e}")),
    };
    match own {
        Ok(d) => std::env::set_var("DISPLAY", d),
        Err(e) => {
            eprintln!("keyboard: skipped ({e})");
            std::process::exit(i32::from(std::env::var_os("CI").is_some()));
        }
    }
    std::env::set_var("GDK_BACKEND", "x11");
    std::env::remove_var("WAYLAND_DISPLAY");
    if std::env::var_os("GSK_RENDERER").is_none() {
        std::env::set_var("GSK_RENDERER", "cairo");
    }
    std::env::set_var("MARIONNET_KERNELS_PATH", images.join("kernels"));
    std::env::set_var("MARIONNET_FILESYSTEMS_PATH", images.join("filesystems"));
    let dir = std::env::temp_dir().join(format!("mrn-gui-keyboard-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("MARIONNET_TMPDIR", &dir);
    let server = Arc::new(Server::new(State::new(Arc::new(Inventory::discover()))).unwrap());
    let outcome: Rc<RefCell<Option<R>>> = Rc::default();
    let out = outcome.clone();
    let d = dir.clone();
    let app = marionnet_gui::app::application(CoreLink::new(server), None, move |ui| {
        let (out, d) = (out.clone(), d.clone());
        glib::spawn_future_local(async move {
            let r = async {
                let p = Person::sit(ui.clone()).await?;
                components(&p, &d).await?;
                elsewhere(&p, &d).await?;
                cables(&p, &d).await?;
                closing(&p, &d).await
            }
            .await;
            *out.borrow_mut() = Some(r);
            ui.set_answer(Some("discard"));
            if let Some(app) = ui.window.application() {
                app.activate_action("quit", None);
            }
        });
    });
    glib::timeout_add_seconds_local_once(300, || {
        eprintln!("keyboard: the application did not end");
        std::process::exit(1);
    });
    let code = app.run_with_args(&["keyboard"]);
    let _ = std::fs::remove_dir_all(&dir);
    let outcome = outcome.borrow().clone();
    match outcome {
        Some(Ok(())) if i32::from(code) == 0 => eprintln!("keyboard: ok"),
        Some(Err(e)) => {
            eprintln!("keyboard: FAILED: {e}");
            std::process::exit(1);
        }
        other => {
            eprintln!("keyboard: FAILED: outcome {other:?}, exit code {code:?}");
            std::process::exit(1);
        }
    }
}
