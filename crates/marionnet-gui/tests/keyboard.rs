// The keys that build the network, pressed on a real keyboard: each adds what it says in the
// Topology view, and none does anything in another view, in a field, a dialog or a menu, or
// while something is being dragged; the cables, with the keyboard and a real pointer; what a key
// that is held does once, like any other; and the cells of the tables, one after the other.
// Copyright (C) 2026  marionnet-rs contributors
// SPDX-License-Identifier: GPL-2.0-or-later

//! Own `main` (`harness = false`, GTK on one thread). The keys are `xdotool`'s: they would go to
//! whatever window has the keyboard, so the test has a display of its own, an `Xvfb` that ends
//! with it. Like the other tests of the window it is skipped where there is no display; without
//! one of the two programs too, but on GitHub that is a failure.
//!
//! With `MRN_SCREENSHOTS=<directory>`, as for `screenshots.rs`, it does not test: it draws a small
//! network with the keys, for the README (`keyboard.gif`, made by ImageMagick).

use adw::prelude::*;
use gtk::{gio, glib};
use marionnet_core::control::Server;
use marionnet_core::inventory::Inventory;
use marionnet_core::model::DevState;
use marionnet_core::project::State;
use marionnet_gui::app::{SHORTCUTS, TOPOLOGY_SHORTCUTS};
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

/// Where the keyboard is, and what is open: for whoever reads of a failure.
fn where_it_is(ui: &Ui) -> String {
    let focus = GtkWindowExt::focus(&ui.window);
    let up = std::iter::successors(focus, |w| w.parent()).take(9);
    let up: Vec<String> = up
        .map(|w| {
            let seen = if w.is_mapped() { "" } else { " (not in sight)" };
            format!("{}{seen}", w.type_())
        })
        .collect();
    let (active, dialogs) = (ui.window.is_active(), ui.window.dialogs().n_items());
    format!("the keyboard is on {up:?}; the window is active: {active}, dialogs: {dialogs}")
}

const THE_WINDOW: &str = "search --sync --onlyvisible --name Marionnet";

/// Who sits at the keyboard.
struct Person {
    ui: Rc<Ui>,
    /// When the last click was.
    clicked: Cell<Instant>,
}

impl Person {
    async fn sit(ui: Rc<Ui>) -> R<Person> {
        let clicked = Cell::new(Instant::now());
        let me = Person { ui, clicked };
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

    /// Hold a key, with those that go with it, until it is so: the display repeats it.
    async fn holds(&self, keys: &str, what: &str, so: impl Fn() -> bool) -> R {
        let all: Vec<&str> = keys.split('+').collect();
        self.does(&format!("keydown {}", all.join(" keydown ")))
            .await?;
        let r = until(what, so).await;
        self.does(&format!("keyup {}", all.join(" keyup "))).await?;
        r
    }

    /// Hold it for so long that it is repeated ten times and more.
    async fn holds_on(&self, keys: &str) -> R {
        let t0 = Instant::now();
        let long = move || t0.elapsed() > Duration::from_millis(1200);
        self.holds(keys, "a while", long).await
    }

    /// The same key, but so soon that the window has not even drawn a frame.
    fn at_once(&self, key: &str) -> R {
        let hands = Command::new("xdotool")
            .args(["key", "--delay", "0", key])
            .status();
        check("xdotool", hands.is_ok_and(|s| s.success()))?;
        WidgetExt::display(&self.ui.window).sync();
        Ok(())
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
            let after = now().await;
            let same = after == before && self.ui.project().active;
            let what = format!("{place}, {} is {action}", keys[0]);
            check(&format!("{what}: {before:?} then {after:?}"), same)?;
        }
        Ok(())
    }

    /// A menu is open.
    fn menu(&self) -> bool {
        let all = all_under(self.ui.window.upcast_ref());
        let open = |w: &gtk::Widget| w.is::<gtk::Popover>() && w.is_mapped();
        all.iter().any(open)
    }

    /// Open the menu of what is selected, with the keyboard on one of its entries.
    async fn points_at(&self, name: &str) -> R {
        self.keys("Menu").await?;
        until("a menu", || self.menu()).await?;
        let all = all_under(self.ui.window.upcast_ref()).into_iter();
        let mut labels = all.filter_map(|w| w.downcast::<gtk::Label>().ok());
        let entry = labels.find(|l| l.is_mapped() && l.text() == name);
        let entry = entry.and_then(|l| l.parent()).ok_or("no entry")?;
        check("the entry does not take the keyboard", entry.grab_focus())
    }

    /// So many dialogs are open, and the last has the keyboard.
    async fn sees(&self, dialogs: u32, what: &str) -> R {
        let w = &self.ui.window;
        let open = || w.dialogs().n_items();
        let ready = || {
            let focus = GtkWindowExt::focus(w);
            let here = |d: adw::Dialog| focus.is_some_and(|f| f.is_ancestor(&d));
            open() == dialogs && w.visible_dialog().is_none_or(here)
        };
        let waited = until(what, ready).await;
        waited.map_err(|e| format!("{e} (dialogs: {})", open()))?;
        // (libadwaita closes no dialog before its first frame)
        let frames = Rc::new(Cell::new(0));
        let f = frames.clone();
        w.add_tick_callback(move |_, _| {
            f.set(f.get() + 1);
            glib::ControlFlow::from(f.get() < 2)
        });
        until("two frames", || frames.get() == 2).await
    }

    /// Where a point of a widget is, in the window.
    fn in_window(&self, w: &impl IsA<gtk::Widget>, at: (f64, f64)) -> R<(i32, i32)> {
        let window = &self.ui.window;
        let at = gtk::graphene::Point::new(at.0 as f32, at.1 as f32);
        let at = w.as_ref().compute_point(window, &at).ok_or("not there")?;
        let off = window.surface_transform();
        let (x, y) = (f64::from(at.x()) + off.0, f64::from(at.y()) + off.1);
        Ok((x.round() as i32, y.round() as i32))
    }

    /// Where a component is.
    fn place_of(&self, name: &str) -> R<(i32, i32)> {
        let m = self.ui.canvas.model();
        let n = m.node(name).ok_or_else(|| format!("no {name}"))?;
        self.in_window(&self.ui.canvas.area, m.to_screen(n.pos))
    }

    /// The pointer goes to something, which may be on its way itself.
    async fn goes_to(&self, place: impl Fn() -> R<(i32, i32)>) -> R {
        // (what was clicked opens its panel a moment later, and the view goes aside)
        self.ui.canvas.let_go().await;
        for _ in 0..50 {
            let (x, y) = place()?;
            let at = format!("mousemove --window %1 {x} {y}");
            self.does(&format!("{THE_WINDOW} {at}")).await?;
            glib::timeout_future(Duration::from_millis(150)).await;
            if place()? == (x, y) {
                return Ok(());
            }
        }
        Err("it does not stay still".into())
    }

    async fn points_to(&self, name: &str) -> R {
        let went = self.goes_to(|| self.place_of(name)).await;
        went.map_err(|e| format!("{name}: {e}"))
    }

    /// A click, that is not the second of two whatever the first was on: it would be another
    /// thing. (GTK gives it to what the pointer has moved on last, whatever is there by now: a
    /// hand is never still.)
    async fn clicks_here(&self) -> R {
        let twice = self.ui.window.settings().gtk_double_click_time().max(0);
        let twice = Duration::from_millis(twice.unsigned_abs().into()) * 5 / 4;
        let since = self.clicked.get().elapsed();
        glib::timeout_future(twice.saturating_sub(since)).await;
        let moves = "mousemove_relative -- 1 0 mousemove_relative -- -1 0";
        self.does(&format!("{moves} click 1")).await?;
        self.clicked.set(Instant::now());
        Ok(())
    }

    async fn clicks(&self, name: &str) -> R {
        self.points_to(name).await?;
        self.clicks_here().await
    }

    async fn clicks_on(&self, w: &gtk::Widget) -> R {
        let window = self.ui.window.upcast_ref::<gtk::Widget>();
        let middle = || (f64::from(w.width()) / 2.0, f64::from(w.height()) / 2.0);
        // (on a busy computer what opens stops on its way: it is there when the pointer finds it)
        let there = || {
            let at = gtk::graphene::Point::new(middle().0 as f32, middle().1 as f32);
            let at = w.compute_point(window, &at);
            let under = at.and_then(|at| {
                let (x, y) = (f64::from(at.x()), f64::from(at.y()));
                window.pick(x, y, gtk::PickFlags::DEFAULT)
            });
            under.is_some_and(|u| u == *w || u.is_ancestor(w))
        };
        until(&format!("a {} in sight", w.type_()), there).await?;
        self.goes_to(|| self.in_window(w, middle())).await?;
        until(&format!("a {} under the pointer", w.type_()), there).await?;
        self.clicks_here().await
    }

    /// The same, to write there.
    async fn clicks_into(&self, w: &gtk::Widget) -> R {
        self.clicks_on(w).await?;
        let focus = || GtkWindowExt::focus(&self.ui.window);
        let there = || focus().is_some_and(|f| f == *w || f.is_ancestor(w));
        until(&format!("the keyboard on the {}", w.type_()), there).await
    }

    /// The panel of a component, and the field with this title.
    async fn field(&self, name: &str, title: &str) -> R<adw::PreferencesRow> {
        self.ui.canvas.select(&[name]);
        let row = || {
            let all = all_under(self.ui.window.upcast_ref()).into_iter();
            let mut rows = all.filter_map(|w| w.downcast::<adw::PreferencesRow>().ok());
            let row = rows.find(|r| r.is_mapped() && r.title() == title);
            row.filter(|_| self.ui.inspector_ready(name))
        };
        until(&format!("the {title} of {name}"), || row().is_some()).await?;
        row().ok_or_else(|| format!("no {title}"))
    }

    /// What the core has in a field of a component.
    async fn has(&self, name: &str, key: &str) -> String {
        let r = self.ui.link.request(format!("get {name}")).await;
        r["fields"][key].as_str().unwrap_or_default().to_string()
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

    /// The button with this tooltip.
    fn button(&self, tip: &str) -> R<gtk::Widget> {
        let mut all = all_under(self.ui.window.upcast_ref()).into_iter();
        let it = all.find(|w| w.tooltip_text().is_some_and(|t| t.starts_with(tip)));
        it.ok_or_else(|| format!("no button {tip:?}"))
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

/// `<Ctrl><Shift>a`, as `xdotool` writes it. (With the newer keyboards it adds an Alt to the
/// keys of functions, called by their name: this is the number of F5.)
fn spoken(key: &str) -> String {
    let key = key.replace("<Ctrl>", "ctrl+").replace("<Alt>", "alt+");
    key.replace("<Shift>", "shift+").replace("F5", "71")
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

    let places = [
        ("the drawing", Some(ui.canvas.area.clone().upcast())),
        ("the dock", Some(p.button("Add a hub")?)),
        ("the title bar", Some(p.button("Main menu")?)),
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
    let before = p.network().await.0.len();
    p.holds_on("ctrl+h").await?;
    let more = p.network().await.0.len() - before;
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

/// The drawing and the lists of the panel have a Ctrl+A of their own: with Shift it is not theirs,
/// it arranges the network, and what is selected stays so.
async fn arranging(p: &Person, dir: &Path) -> R {
    let ui = &p.ui;
    p.begins(&dir.join("arranging.mar")).await?;
    p.adds("ctrl+h ctrl+w").await?;
    until("the panel of the switch", || ui.inspector_ready("S1")).await?;
    let row = all_under(ui.window.upcast_ref()).into_iter();
    let row = row
        .into_iter()
        .find(|w| w.is::<adw::SwitchRow>() && w.is_mapped());
    let places = [
        ("the drawing", Some(ui.canvas.area.clone().upcast())),
        ("a row of the panel", Some(row.ok_or("no row")?)),
        ("nowhere", None),
    ];
    let arrange = ui.window.lookup_action("arrange");
    let arrange = arrange.and_downcast::<gio::SimpleAction>();
    let times = Rc::new(Cell::new(0));
    let t = times.clone();
    let heard = arrange.as_ref().ok_or("no action")?;
    let heard = heard.connect_activate(move |_, _| t.set(t.get() + 1));
    for (i, (place, w)) in places.iter().enumerate() {
        GtkWindowExt::set_focus(&ui.window, w.as_ref());
        p.keys("ctrl+shift+a").await?;
        let (times, now) = (times.get(), p.selected());
        let what = format!("from {place}: arranged {times} times, {now:?} selected");
        check(&what, times == i + 1 && now == ["S1"])?;
    }
    arrange.ok_or("no action")?.disconnect(heard);
    p.keys("ctrl+a").await?;
    let all = p.selected() == ["S1", "m1"];
    check("Ctrl+A does not select everything", all)
}

/// Where the keys have to do nothing, or what they do everywhere else.
async fn elsewhere(p: &Person, dir: &Path) -> R {
    let ui = &p.ui;
    p.begins(&dir.join("elsewhere.mar")).await?;
    p.adds("ctrl+h ctrl+w").await?;
    let one = p.selected();
    check(&format!("{one:?} selected"), one == ["S1"])?;
    for view in ["interfaces", "defects", "snapshots", "documents"] {
        // the drawing goes away with the next frame, in the newer libadwaita
        let before = p.network().await;
        ui.show_view(view);
        p.at_once("ctrl+h")?;
        p.does("version").await?;
        let same = p.network().await == before;
        check(&format!("just come to the view {view}, Ctrl+H adds"), same)?;
        p.nothing(&format!("in the view {view}")).await?;
        ui.show_view("topology");
    }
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

    // a menu keeps its keys (F10 opens it too, but some xdotools add an Alt to it)
    p.button("Main menu")?.grab_focus();
    p.keys("space").await?;
    until("the main menu", || p.menu()).await?;
    p.nothing("with a menu open").await?;
    p.keys("Escape").await?;
    until("no menu", || !p.menu()).await?;

    // while a component is being dragged
    p.points_to(&one[0]).await?;
    p.does("mousedown 1").await?;
    let r = p.nothing("while something is dragged").await;
    p.does("mouseup 1").await?;
    r?;
    let then = p.adds("ctrl+w").await?.0;
    check("let go, the keys do nothing", then.len() == 1)
}

/// The fields of the panel: the keys are the text's while something is being written, and
/// Ctrl+C when a part of it is selected; then, that the keyboard is still there is no matter.
async fn fields(p: &Person, dir: &Path) -> R {
    let ui = &p.ui;
    p.begins(&dir.join("fields.mar")).await?;
    p.asks("add hub H1").await?;
    let one = async |keys: &str, place: &str| -> R<String> {
        let (new, cables) = p.adds(keys).await?;
        let what = format!("{place}, {keys} adds {new:?} {cables:?}");
        check(&what, new.len() == 1 && cables.is_empty())?;
        Ok(new[0].clone())
    };

    // a text that is only read
    p.asks("add machine m0").await?;
    p.field("m0", "Name").await?;
    let shown = || all_under(ui.window.upcast_ref()).into_iter();
    let page = |w: &gtk::Widget| {
        let label = w.downcast_ref::<gtk::Label>();
        w.is_mapped() && label.is_some_and(|l| l.text() == "Journals")
    };
    let page = shown().find(page).ok_or("no journals")?;
    p.clicks_on(&page).await?;
    let journal = || shown().find(|w| w.is::<gtk::TextView>() && w.is_mapped());
    until("a journal", || journal().is_some()).await?;
    p.clicks_into(&journal().ok_or("no journal")?).await?;
    one("ctrl+g", "in a journal").await?;

    // the buttons of a number
    let ports = p.field("H1", "Ports").await?;
    let more = all_under(ports.upcast_ref()).into_iter();
    let more = more.into_iter().find(|w| w.has_css_class("up"));
    p.clicks_on(&more.ok_or("no +")?).await?;
    one("ctrl+h", "after the + of the ports").await?;
    let now = p.has("H1", "port_no").await;
    check(&format!("after the +, {now} ports"), now == "6")?;

    // a field with nothing written in it yet; and one with a text selected
    let name = p.field("H1", "Name").await?;
    p.clicks_into(name.upcast_ref()).await?;
    one("ctrl+w", "in a field").await?;
    p.field("H1", "Name").await?.grab_focus();
    p.copies("H1").await?;
    check("Ctrl+C is a cable too", ui.canvas.tool() == Tool::Off)?;
    one("ctrl+u", "with a text selected").await?;

    // what is being written, and the button that gives it
    ui.link.request("set H1 label first").await;
    let label = p.field("H1", "Label").await?;
    p.clicks_into(label.upcast_ref()).await?;
    p.does("type --delay 0 more").await?;
    p.nothing("in a field that is being written").await?;
    p.does("type --delay 0 second").await?;
    p.keys("Tab").await?;
    let at = GtkWindowExt::focus(&ui.window);
    let at = at.is_some_and(|w| w.is::<gtk::Button>() && w.is_ancestor(&label));
    check("no button gives what is written", at)?;
    p.nothing("on the button of what is being written").await?;
    let now = p.has("H1", "label").await;
    check(&format!("half a text is its label: {now}"), now == "first")?;
    // given, it is no more being written, even if the core has not heard of it yet
    p.keys("shift+Tab End").await?;
    one("Return ctrl+r", "after a text is given").await?;
    let now = p.has("H1", "label").await;
    check(&format!("the text given: {now}"), now.ends_with("second"))?;

    // what is refused is still being written, and whoever has gone on is told
    for (keys, told) in [("Return", false), ("Return ctrl+d", true)] {
        let heard = ui.toasts_shown().len();
        let said = || ui.toasts_shown().split_off(heard);
        p.field("H1", "Name").await?.grab_focus();
        p.keys("ctrl+a").await?;
        p.does("type --delay 0 S1").await?;
        if told {
            one(keys, "after a name is given").await?;
        } else {
            p.keys(keys).await?;
            let why = ui.inspector_error("name");
            check("the name of another is taken", why.is_some())?;
            p.nothing("in a field that is refused").await?;
            p.keys("Escape").await?;
            let why = ui.inspector_error("name");
            check("put back, it is still refused", why.is_none())?;
        }
        let this = |t: &String| t.starts_with("H1: ");
        let is_told = said().iter().any(this);
        check(&format!("{keys}, then: {:?}", said()), is_told == told)?;
        ui.canvas.area.grab_focus();
        ui.canvas.select(&[]);
    }
    Ok(())
}

/// A field that is left gives what is written in it, wherever one goes; Escape puts back what was
/// there.
async fn left(p: &Person, dir: &Path) -> R {
    let ui = &p.ui;
    p.begins(&dir.join("left.mar")).await?;
    p.adds("ctrl+w").await?;
    p.adds("ctrl+u").await?;
    let empty = async || -> R {
        let corner = || p.in_window(&ui.canvas.area, (12.0, 12.0));
        p.goes_to(corner).await?;
        p.clicks_here().await?;
        let drawing = || GtkWindowExt::focus(&ui.window) == Some(ui.canvas.area.clone().upcast());
        until("the keyboard on the drawing", drawing).await
    };
    let writes = async |name: &str, title: &str, text: &str| -> R {
        let row = p.field(name, title).await?;
        p.clicks_into(row.upcast_ref()).await?;
        p.keys("ctrl+a").await?;
        p.does(&format!("type --delay 0 {text}")).await
    };
    let has = async |name: &str, key: &str, value: &str, after: &str| -> R {
        let now = p.has(name, key).await;
        check(
            &format!("{after}, the {key} of {name}: {now}"),
            now == value,
        )
    };

    // to a place where there is nothing: the panel closes
    writes("S1", "Label", "uplink").await?;
    empty().await?;
    check("S1 is still chosen", ui.canvas.model().selection.is_empty())?;
    has("S1", "label", "uplink", "a click on nothing").await?;
    let ports = async |name: &str, n: &str| -> R {
        let row = p.field(name, "Ports").await?;
        let all = all_under(row.upcast_ref()).into_iter();
        let number = all.into_iter().find(|w| w.is::<gtk::Text>());
        p.clicks_into(&number.ok_or("no number")?).await?;
        p.keys("ctrl+a").await?;
        p.does(&format!("type --delay 0 {n}")).await
    };
    ports("S1", "8").await?;
    empty().await?;
    has("S1", "port_no", "8", "a click on nothing").await?;

    // to another component, which is the one chosen then, though this one gets its name now
    writes("S1", "Name", "centre").await?;
    p.clicks("H1").await?;
    has("centre", "name", "centre", "a click on H1").await?;
    until("the panel of H1", || ui.inspector_ready("H1")).await?;
    let chosen = ui.canvas.model().selection;
    check(&format!("chosen: {chosen:?}"), chosen.iter().eq(["H1"]))?;
    // to the same one, to move it
    writes("centre", "Name", "core1").await?;
    p.points_to("centre").await?;
    let at = |name: &str| ui.canvas.model().node(name).map(|n| n.pos);
    let from = at("centre").ok_or("no centre")?;
    let steps = "mousemove_relative -- 0 40 mousemove_relative -- 0 40";
    p.does(&format!("mousedown 1 {steps}")).await?;
    has("core1", "name", "core1", "taken with the pointer").await?;
    p.does(&format!("{steps} mouseup 1")).await?;
    ui.canvas.let_go().await;
    let to = at("core1").ok_or("no core1")?;
    let moved = to.0 == from.0 && to.1 > from.1 + 100.0;
    check(&format!("from {from:?} it goes to {to:?}"), moved)?;

    // a name, and a number, before the core has heard of the name
    let row = p.field("core1", "Ports").await?;
    let number = all_under(row.upcast_ref()).into_iter();
    let number = number.into_iter().find(|w| w.is::<gtk::Text>());
    let number = number.ok_or("no number")?;
    let middle = (f64::from(number.width()) / 2.0, 8.0);
    let (x, y) = p.in_window(&number, middle)?;
    writes("core1", "Name", "core2").await?;
    let (pressed, busy) = std::sync::mpsc::channel::<()>();
    let link = ui.link.clone();
    glib::spawn_future_local(async move {
        link.with_server(move |_| busy.recv().is_ok()).await;
    });
    let there = format!("mousemove --window %1 {x} {y} click 1");
    let ten = "key ctrl+a type --args 1 --delay 0 10 key Return";
    p.hands(&format!("{THE_WINDOW} {there} {ten}")).await?;
    drop(pressed);
    p.does("version").await?;
    has("core2", "port_no", "10", "after its name").await?;
    until("the panel of core2", || ui.inspector_ready("core2")).await?;

    // Escape puts back what was there, and the keys are the drawing's again
    writes("H1", "Label", "no").await?;
    p.keys("Escape").await?;
    let new = p.adds("ctrl+g").await?.0;
    check(&format!("after Escape, ctrl+g adds {new:?}"), new == ["G1"])?;
    has("H1", "label", "", "Escape").await?;
    ports("core2", "12").await?;
    p.keys("Escape").await?;
    empty().await?;
    has("core2", "port_no", "10", "Escape").await?;

    // what is being written is saved
    writes("H1", "Label", "saved").await?;
    p.keys("ctrl+s").await?;
    until("the project saved", || ui.project().saved).await?;
    has("H1", "label", "saved", "Ctrl+S").await?;
    // to another window, from which one comes back: it is still being written
    p.does("type --delay 0 _half").await?;
    let windows = || gtk::Window::toplevels().n_items();
    p.keys("ctrl+question").await?;
    until("the list of the keys", || windows() > 1).await?;
    glib::timeout_future(Duration::from_millis(300)).await;
    has("H1", "label", "saved", "another window").await?;
    p.keys("Escape").await?;
    until("the end of the list", || windows() == 1).await?;
    p.does(&format!("{THE_WINDOW} windowfocus")).await?;
    until("the window again", || ui.window.is_active()).await?;
    p.does("type --delay 0 _whole").await?;
    empty().await?;
    has("H1", "label", "saved_half_whole", "the window again").await?;

    // what is not taken is said
    let heard = ui.toasts_shown().len();
    writes("H1", "Name", "core2").await?;
    empty().await?;
    let said = ui.toasts_shown().split_off(heard);
    let this = |t: &String| t.starts_with("H1: ") && t.contains("core2");
    check(
        &format!("a name that is taken: {said:?}"),
        said.iter().any(this),
    )
}

/// The cells of the tables: what is written in one is given when it is left, however that is, and
/// the keyboard stays where it has gone: in the next cell, in a dialog, in another view.
async fn cells(p: &Person, dir: &Path) -> R {
    let ui = &p.ui;
    p.begins(&dir.join("cells.mar")).await?;
    p.asks("add machine m1").await?;
    p.keys("alt+2").await?;
    let table = ui.tables.interfaces.clone();
    let (mtu, address, gateway) = (2, 3, 4);
    let cell = |col| table.cell("m1 eth0", col).filter(|c| c.is_mapped());
    until("the interfaces of m1", || cell(address).is_some()).await?;
    let clicks = async |col| -> R {
        let cell = cell(col).ok_or("no cell")?;
        p.clicks_on(cell.upcast_ref()).await?;
        until("a cell that is being written", || cell.is_editing()).await
    };
    let has = async |after: &str, all: [&str; 3]| -> R {
        let r = ui.link.request("ifconfig m1").await;
        let port = &r["rows"][0]["children"][0]["fields"];
        let now = ["MTU", "IPv4 address", "IPv4 gateway"].map(|c| &port[c]);
        check(&format!("{after}: {now:?}"), now == all)
    };
    // (GTK remembers a cell that was left a tenth of a second later)
    let later = || glib::timeout_future(Duration::from_millis(300));
    let focus = || GtkWindowExt::focus(&ui.window);
    let on = |col| cell(col).is_some_and(|c| focus() == Some(c.upcast()));

    // one after the other, slowly, and faster than anybody
    clicks(address).await?;
    p.does("type --delay 0 10.0.0.1/24").await?;
    clicks(gateway).await?;
    p.does("type --delay 0 10.0.").await?;
    later().await;
    p.does("type --delay 0 0.254").await?;
    p.keys("Return").await?;
    has("two cells", ["1500", "10.0.0.1/24", "10.0.0.254"]).await?;
    clicks(mtu).await?;
    let next = cell(address).ok_or("no address")?;
    let middle = (
        f64::from(next.width()) / 2.0,
        f64::from(next.height()) / 2.0,
    );
    let (x, y) = p.in_window(&next, middle)?;
    let write = "type --args 1 --delay 0";
    let click = format!("mousemove --window %1 {x} {y} click 1");
    p.does(&format!(
        "{THE_WINDOW} {write} 1400 {click} {write} 10.0.0.2/24 key Return"
    ))
    .await?;
    has("two cells at once", ["1400", "10.0.0.2/24", "10.0.0.254"]).await?;

    // Enter, held, goes to write in the cell; Escape leaves it as it was
    check("the cell has not the keyboard", on(address))?;
    let times = Rc::new(Cell::new(0));
    let (t, this) = (times.clone(), cell(address).ok_or("no address")?);
    let hears = this.connect_editing_notify(move |_| t.set(t.get() + 1));
    p.holds_on("Return").await?;
    this.disconnect(hears);
    let once = this.is_editing() && times.get() == 1;
    check(&format!("Enter, held: {} times", times.get()), once)?;
    p.does("type --delay 0 no").await?;
    p.keys("Escape").await?;
    has("Escape", ["1400", "10.0.0.2/24", "10.0.0.254"]).await?;

    // the keyboard goes on, in a cell and in a dialog
    clicks(mtu).await?;
    p.does("type --delay 0 1300").await?;
    p.keys("Tab").await?;
    later().await;
    check("Tab does not go on", !on(mtu) && focus().is_some())?;
    has("Tab", ["1300", "10.0.0.2/24", "10.0.0.254"]).await?;
    clicks(address).await?;
    p.does("type --delay 0 10.0.0.3/24").await?;
    let asks = WidgetExt::activate_action(&ui.window, "app.preferences", None);
    asks.map_err(|e| e.to_string())?;
    p.sees(1, "the preferences, from a cell").await?;
    later().await;
    p.sees(1, "the preferences, a moment later").await?;
    has("a dialog", ["1300", "10.0.0.3/24", "10.0.0.254"]).await?;
    p.keys("Escape").await?;
    p.sees(0, "the end of the preferences").await?;
    // (seen again, a cell is not being written any more)
    let is_as_it_was = async |col, text: &str| -> R {
        until(&format!("the cell of {text} again"), || on(col)).await?;
        p.does("type --delay 0 99").await?;
        let now = cell(col).map(|c| c.text());
        let same = now.as_deref() == Some(text);
        check(&format!("the cell of {text} has {now:?}"), same)
    };
    is_as_it_was(address, "10.0.0.3/24").await?;

    // the keys of the drawing, just come back from a cell
    clicks(gateway).await?;
    p.does("type --delay 0 10.0.0.1").await?;
    ui.show_view("topology");
    later().await;
    let seen = |w: gtk::Widget| w.is_mapped();
    check("the keyboard is out of sight", focus().is_some_and(seen))?;
    let new = p.adds("ctrl+h").await?.0;
    check(&format!("from a cell, ctrl+h adds {new:?}"), new.len() == 1)?;
    has("another view", ["1300", "10.0.0.3/24", "10.0.0.1"]).await?;
    ui.show_view("interfaces");
    is_as_it_was(gateway, "10.0.0.1").await?;

    // a field of the panel had the keyboard, and does not take it any more
    ui.show_view("topology");
    let field = p.field("m1", "Name").await?;
    field.grab_focus();
    p.keys("alt+2").await?;
    clicks(address).await?;
    field.set_sensitive(false);
    p.keys("alt+1").await?;
    let drawing = || focus() == Some(ui.canvas.area.clone().upcast());
    check(
        &format!("back, the keyboard is on {:?}", focus()),
        drawing(),
    )?;
    field.set_sensitive(true);

    // what is being written is saved, and is not lost with the window
    p.keys("alt+2").await?;
    clicks(mtu).await?;
    p.does("type --delay 0 1200").await?;
    p.keys("ctrl+s").await?;
    until("the project saved", || ui.project().saved).await?;
    has("Ctrl+S", ["1200", "10.0.0.3/24", "10.0.0.1"]).await?;
    clicks(mtu).await?;
    p.does("type --delay 0 1100").await?;
    ui.window.close();
    p.sees(1, "the question about what was just written")
        .await?;
    p.keys("Escape").await?;
    p.sees(0, "the end of the question").await?;
    has("the window closed", ["1100", "10.0.0.3/24", "10.0.0.1"]).await?;
    // the change of a machine that runs is asked about first
    let runs = async |state| -> R {
        let change = move |st: &mut State| {
            st.net.nodes[0].state = state;
            st.changed();
        };
        ui.link.with_state(change).await.ok_or("no core")?;
        let shown = || ui.canvas.model().node("m1").map(|n| n.state) == Some(state);
        until("the state of m1", shown).await
    };
    runs(DevState::On).await?;
    clicks(mtu).await?;
    p.does("type --delay 0 1000").await?;
    ui.window.close();
    for question in ["Restart m1?", "Save changes?"] {
        p.sees(1, question).await?;
        let asked = ui.window.visible_dialog();
        let asked = asked.and_downcast::<adw::AlertDialog>();
        let asked = asked.and_then(|d| d.heading()).unwrap_or_default();
        let text = cell(mtu).map(|c| (c.text(), c.is_editing()));
        let what = format!("{question} is {asked}, the cell {text:?}");
        check(&what, asked == question)?;
        p.keys("Escape").await?;
    }
    p.sees(0, "the end of the questions").await?;
    has("a machine runs", ["1000", "10.0.0.3/24", "10.0.0.1"]).await?;
    runs(DevState::Off).await?;
    p.keys("alt+1").await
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
        p.clicks_here().await?;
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
    // from one that gets another name meanwhile
    ui.canvas.select(&["S1"]);
    p.keys("ctrl+c").await?;
    ui.rename("S1", "centre").await;
    let renamed = || ui.canvas.model().node("centre").is_some();
    until("the new name", renamed).await?;
    let from = ui.canvas.wire_from();
    let still = from.as_deref() == Some("centre");
    check(&format!("renamed, it begins at {from:?}"), still)?;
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

/// A key that is held goes on for who writes, moves or zooms; anything else it does once. And
/// behind a dialog the keys of the window do nothing.
async fn held(p: &Person, dir: &Path) -> R {
    let ui = &p.ui;
    p.begins(&dir.join("held.mar")).await?;
    p.adds("ctrl+h ctrl+w").await?;
    let dialogs = || ui.window.dialogs().n_items();
    for key in ["<Ctrl><Shift>w", "<Shift>F5", "<Ctrl>comma", "F2"] {
        // (twice: what is let go in the dialog is let go)
        for time in ["", " again"] {
            p.holds_on(&spoken(key)).await?;
            p.sees(1, &format!("one dialog, {key} held{time}")).await?;
            if key == "F2" {
                let field = GtkWindowExt::focus(&ui.window).and_downcast::<gtk::Text>();
                let field = field.ok_or("no field")?;
                let long = || field.text().ends_with("     ");
                p.holds("space", "a space that goes on", long).await?;
            }
            p.keys("Escape").await?;
            p.sees(0, &format!("the end of the dialog of {key}"))
                .await?;
        }
    }
    let heard = ui.toasts_shown().len();
    p.holds_on("ctrl+s").await?;
    let said = || ui.toasts_shown().split_off(heard);
    until("the project saved", || !said().is_empty()).await?;
    ui.link.read_state(|_| ()).await;
    check(
        &format!("Ctrl+S, held: {:?}", said()),
        said() == ["Project saved"],
    )?;
    // (now there would be nothing to ask about)
    p.adds("ctrl+u").await?;

    // a dialog is open: the keys of the window wait
    p.keys("ctrl+shift+w").await?;
    p.sees(1, "the question").await?;
    let question = ui.window.visible_dialog();
    let now = || {
        let (m, saved) = (ui.canvas.model(), ui.project().saved);
        let off = m.nodes.iter().all(|n| n.state == DevState::Off);
        let shown = (ui.canvas.area.is_mapped(), m.zoom, m.pan);
        let windows = gtk::Window::list_toplevels().len();
        let same = ui.window.visible_dialog() == question;
        (saved, off, shown, windows, dialogs(), same)
    };
    let before = now();
    for (action, keys, _, _) in SHORTCUTS {
        p.keys(&spoken(keys[0])).await?;
        let what = format!("with a question open, {} is {action}", keys[0]);
        check(
            &format!("{what}: {before:?} then {:?}", now()),
            now() == before,
        )?;
    }
    // who asks to quit from elsewhere (the desktop, a signal) asks the same, in its place…
    let quit = || {
        let app = ui.window.application();
        app.inspect(|a| a.activate_action("quit", None));
    };
    quit();
    let another = || ui.window.visible_dialog() != question;
    until("the question of who quits", another).await?;
    p.sees(1, "one question").await?;
    p.keys("Escape").await?;
    p.sees(0, "the end of the question").await?;
    // …or over another dialog
    p.keys("ctrl+comma").await?;
    p.sees(1, "the preferences").await?;
    quit();
    p.sees(2, "the question, over the preferences").await?;
    p.keys("Escape").await?;
    p.sees(1, "the preferences alone").await?;
    p.keys("Escape").await?;
    p.sees(0, "the end of the preferences").await?;

    // twice, before the core can say if there is something to save
    let (pressed, busy) = std::sync::mpsc::channel::<()>();
    let (begins, is_busy) = async_channel::bounded(1);
    let link = ui.link.clone();
    glib::spawn_future_local(async move {
        let job = move |_: &mut State| {
            let _ = begins.send_blocking(());
            busy.recv().is_ok()
        };
        link.with_state(job).await;
    });
    is_busy.recv().await.map_err(|e| e.to_string())?;
    p.hands("key --delay 0 ctrl+shift+w ctrl+shift+w").await?;
    check("asked before the core answers", dialogs() == 0)?;
    drop(pressed);
    p.sees(1, "the question asked twice").await?;
    p.keys("Escape").await?;
    p.sees(0, "the end of the question asked twice").await?;
    check("closed, though nobody says so", ui.project().active)?;

    // a menu takes the keyboard, and gives it back when it is closed; the key that opened it was
    // let go there: pressed again, it is not one that is held
    ui.canvas.select(&["S1"]);
    ui.canvas.area.grab_focus();
    for time in ["first", "second"] {
        p.holds("Menu", &format!("the menu, the {time} time"), || p.menu())
            .await?;
        p.keys("Escape").await?;
        until("the end of the menu", || !p.menu()).await?;
    }
    // what an entry opens is not answered by the same key, which is still held: a field…
    p.points_at("Rename…").await?;
    p.holds_on("Return").await?;
    p.sees(1, "the new name").await?;
    p.keys("Escape").await?;
    p.sees(0, "the end of the new name").await?;
    // …a question
    p.points_at("Delete").await?;
    p.holds_on("Return").await?;
    p.sees(1, "the question about the switch").await?;
    // …but by the one that is pressed then
    let all = all_under(ui.window.upcast_ref()).into_iter();
    let mut buttons = all.filter_map(|w| w.downcast::<gtk::Button>().ok());
    let cancel = buttons.find(|b| b.label().is_some_and(|l| l == "Cancel"));
    cancel.ok_or("no answer")?.grab_focus();
    p.keys("Return").await?;
    p.sees(0, "the answer").await?;

    // what has the keyboard: a component, whose terminal it opens (here it is only counted)
    let opened = Rc::new(Cell::new(0));
    let o = opened.clone();
    ui.canvas.on_activate(move |_| o.set(o.get() + 1));
    p.holds_on("Return").await?;
    let n = opened.get();
    check(&format!("Enter, held, opens {n} terminals"), n == 1)?;
    // what moves goes on
    let at = || ui.canvas.model().node("S1").map_or(0.0, |n| n.pos.0);
    let before = at();
    p.holds("Right", "an arrow that goes on", || at() > before + 50.0)
        .await?;
    let zoom = || ui.canvas.model().zoom;
    let before = zoom();
    p.holds("ctrl+minus", "a zoom that goes on", || {
        zoom() < before * 0.6
    })
    .await?;
    // a button of the dock (GTK presses it a moment later)
    p.button("Add a hub")?.grab_focus();
    let there = ui.canvas.model().nodes.len();
    let hubs = || ui.canvas.model().nodes.len() - there;
    p.holds_on("Return").await?;
    until("the hub", || hubs() > 0).await?;
    check(&format!("Enter, held, adds {} hubs", hubs()), hubs() == 1)?;
    // what was let go in another window is not held any more
    let windows = || gtk::Window::toplevels().n_items();
    for time in ["first", "second"] {
        let list = format!("the list of the keys, the {time} time");
        p.holds("ctrl+question", &list, || windows() > 1).await?;
        glib::timeout_future(Duration::from_millis(300)).await;
        p.keys("Escape").await?;
        until("the end of the list", || windows() == 1).await?;
    }
    Ok(())
}

/// Ctrl+W adds a switch: what closes the project is another key.
async fn closing(p: &Person, dir: &Path) -> R {
    let ui = &p.ui;
    p.begins(&dir.join("closing.mar")).await?;
    let new = p.adds("ctrl+w").await?.0;
    check("no switch", new == ["S1"])?;
    check("Ctrl+W closes the project", ui.project().active)?;
    // what was asked just before is not lost, though the core has nothing to save yet
    p.keys("ctrl+s").await?;
    until("the project saved", || ui.project().saved).await?;
    let (pressed, busy) = std::sync::mpsc::channel::<()>();
    let link = ui.link.clone();
    glib::spawn_future_local(async move {
        link.with_server(move |_| busy.recv().is_ok()).await;
    });
    p.hands("key --delay 0 ctrl+h ctrl+shift+w").await?;
    drop(pressed);
    p.sees(1, "the question about what was just added").await?;
    p.keys("Escape").await?;
    p.sees(0, "the end of the question").await?;
    p.keys("Escape ctrl+c").await?;
    let on = ui.canvas.tool() == Tool::OneCable;
    check("no cable begins", on)?;
    ui.set_answer(Some("discard"));
    p.keys("ctrl+shift+w").await?;
    until("the project closed", || !ui.project().active).await?;
    let off = ui.canvas.tool() == Tool::Off;
    check("the cable is not given up", off)
}

/// The README's picture that moves: a small network drawn with these keys, each written on it as
/// it is pressed.
struct Film<'a> {
    p: &'a Person,
    dir: &'a Path,
    /// What ImageMagick makes it of.
    frames: RefCell<Vec<String>>,
    /// In the window's surface, as `Person::place_of`.
    pointer: Cell<(i32, i32)>,
}

impl Film<'_> {
    /// The window as it is now, for so many hundredths of a second, with what is said of it, and
    /// the pointer, which is not in what `import` takes.
    fn shot(&self, said: &str, hundredths: u32) -> R {
        let window = &self.p.ui.window;
        let (w, h, off) = (window.width(), window.height(), window.surface_transform());
        let (left, top) = (off.0 as i32, off.1 as i32);
        let mut frames = self.frames.borrow_mut();
        let file = self.dir.join(format!("{:04}.png", frames.len()));
        let file = file.display().to_string();
        let inside = format!("{w}x{h}+{left}+{top}");
        let taken = Command::new("import")
            .args(["-window", "root", "-crop", &inside, "+repage", &file])
            .status();
        check("import failed", taken.is_ok_and(|s| s.success()))?;
        let (x, y) = self.pointer.get();
        let (x, y) = (x - left, y - top);
        let mut draw = format!(
            "translate {x},{y} fill black stroke white \
             polygon 0,0 0,22 5,17 9,26 13,24 9,15 16,15 translate {},{}",
            -x, -y
        );
        if !said.is_empty() {
            let (left, right) = (w / 2 - 190, w / 2 + 190);
            draw += &format!(
                " stroke none fill #202020e0 roundrectangle {left},{} {right},{} 14,14 \
                 fill white font-size 22 gravity north text 0,{} '{said}'",
                h - 130,
                h - 80,
                h - 117
            );
        }
        let delay = hundredths.to_string();
        let frame = ["-delay", &delay, "(", &file, "-draw", &draw, ")"];
        frames.extend(frame.map(String::from));
        Ok(())
    }

    /// The same, when what was asked is done and drawn.
    async fn after(&self, said: &str, hundredths: u32) -> R {
        glib::timeout_future(Duration::from_millis(700)).await;
        self.shot(said, hundredths)
    }

    /// The pointer goes there, in sight.
    async fn goes_to(&self, to: (i32, i32), said: &str) -> R {
        let from = self.pointer.get();
        for i in 1..=8 {
            let on_the_way = |a: i32, b: i32| a + (b - a) * i / 8;
            let (x, y) = (on_the_way(from.0, to.0), on_the_way(from.1, to.1));
            let there = format!("{THE_WINDOW} mousemove --window %1 {x} {y}");
            self.p.does(&there).await?;
            self.pointer.set((x, y));
            glib::timeout_future(Duration::from_millis(60)).await;
            self.shot(said, 5)?;
        }
        Ok(())
    }

    async fn clicks(&self, name: &str, said: &str) -> R {
        self.goes_to(self.p.place_of(name)?, said).await?;
        self.p.clicks_here().await
    }
}

async fn film(p: &Person, dir: &Path, to: &Path) -> R {
    let away = (420, 640);
    let f = Film {
        p,
        dir,
        frames: RefCell::default(),
        pointer: Cell::new(away),
    };
    p.begins(&dir.join("lab.mar")).await?;
    f.after("", 100).await?;
    let hosts = ["m1", "m2", "m3"];
    p.adds("ctrl+w").await?;
    f.after("Ctrl + W     a switch", 90).await?;
    for _ in hosts {
        p.adds("ctrl+h").await?;
        f.after("Ctrl + H     a host", 90).await?;
    }
    f.clicks("S1", "").await?;
    f.after("", 50).await?;
    for host in hosts {
        let said = "Ctrl + C     a cable";
        p.keys("ctrl+c").await?;
        f.after(said, 40).await?;
        f.clicks(host, said).await?;
        f.after(said, 60).await?;
    }
    f.goes_to(away, "").await?;
    p.keys("ctrl+shift+a").await?;
    f.after("Ctrl + Shift + A     arranged", 350).await?;
    // (the same colours in every frame: what does not move is written once)
    let made = Command::new("convert")
        .args(["-font", "Cantarell-Bold", "-loop", "0"])
        .args(f.frames.take())
        .args(["+dither", "+remap", "-layers", "optimize"])
        .arg(to.join("keyboard.gif"))
        .status();
    check("convert failed", made.is_ok_and(|s| s.success()))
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
                if let Some(to) = std::env::var_os("MRN_SCREENSHOTS") {
                    return film(&p, &d, Path::new(&to)).await;
                }
                components(&p, &d).await?;
                arranging(&p, &d).await?;
                elsewhere(&p, &d).await?;
                fields(&p, &d).await?;
                left(&p, &d).await?;
                cells(&p, &d).await?;
                cables(&p, &d).await?;
                closing(&p, &d).await?;
                held(&p, &d).await
            }
            .await;
            if let Err(e) = &r {
                eprintln!("keyboard: FAILED: {e}");
                eprintln!("keyboard: {}", where_it_is(&ui));
                // (what is still being asked would not let it end)
                for _ in 0..3 {
                    ui.window.visible_dialog().inspect(|d| d.force_close());
                }
                ui.link.read_state(|_| ()).await;
            }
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
        Some(Err(_)) => std::process::exit(1),
        other => {
            eprintln!("keyboard: FAILED: outcome {other:?}, exit code {code:?}");
            std::process::exit(1);
        }
    }
}
