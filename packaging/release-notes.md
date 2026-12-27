## What's new in 1.0

**Why 1.0.** What the original Marionnet does is here, on the same projects, with the same guests
and for the same scripts, and Kathará's labs open beside them, on PCs and on ARM computers. What
differs from the original is listed, one thing at a time, in
[COMPATIBILITY.md](https://github.com/Mattex125/marionnet-rust/blob/main/COMPATIBILITY.md). From
here on, a project or a script that works with 1.0 is meant to work with every later 1.x. This
version follows 0.2.0: there was no 0.3.

**ARM computers.** marionnet-rs now runs on Linux laptops with an ARM processor and, in a Linux
virtual machine, on Macs with Apple Silicon
([how](https://github.com/Mattex125/marionnet-rust#on-a-mac)). The original's machines are
User-Mode Linux kernels, which exist for Intel and AMD only; on ARM every machine is a container
instead, run by [Podman](https://podman.io) without any privilege, with
[Kathará's official images](https://hub.docker.com/u/kathara) (Debian 12, FRRouting, Quagga).
Switches, cables and their defects, consoles, startup scripts, snapshots and the control socket
are the same, and a project opens on both kinds of computer. The same command installs it.

**Kathará labs on their own images.** On ARM always, and on a PC after `marionnet images fetch
--containers`, each device of an imported lab runs the image it runs in Kathará. What the
User-Mode Linux kernels lack is there: IP-in-IP and GRE tunnels, VXLAN, multipath routes, `ip
rule`, and the P4 and SDN labs (`marionnet images fetch kathara/bmv2`, or the image the import
names). Any container image with `bash` can be a machine. On a PC nothing changes for who does
not ask for it: the original's guests stay the default.

**The NAT bridge and the LAN bridge work without the original Marionnet.** They did not: the
packages of 0.1.0 and 0.2.0 lacked a library of the original's that their two helpers read, so
the bridges worked only where the original was installed too. Upgrading is enough (on Arch,
install `jq`, `iptables` and `dnsmasq` as well: `marionnet doctor` says so).

**Closing a project loses no work.** In 0.1.0 and 0.2.0 a project saved before its machines were
started, and not touched since, was closed without a question, and what had been written on their
disks was lost. And who stopped the machines and at once closed the project with *Save* saved it
while they were still shutting down: what they wrote last could be missing. Now closing asks, and
the project waits for its machines, as in the original Marionnet. Until you upgrade, wait until
every machine is off, then save, then close.

**Nor does a crash.** What you had not saved when Marionnet, or your desktop session, ended
abruptly is found the next time, with the disks of the machines, and becomes a project of its own
beside yours, if you want it (`marionnet recover` in a terminal). Ctrl+C in the terminal that
started Marionnet ended everything at once: it now asks, like the window's close button.

**Wireshark on your screen.** The graphical programs of the Debian machines (`wireshark`, `xterm`,
`geany`…) open on your screen, as in the original; before, they answered "Can't open display".
Only your own machines can use the screen this way, and nobody on the network.

**Starting and stopping are quick.** Each switch took almost two seconds to start, one after the
other, and half a second to go when you closed the project; whatever you asked meanwhile waited for
the last of them. Now twelve switches are on in half a second, and off, or closed, in less. A
classic router waited two seconds for each of its Quagga terminals before it began to start: no
more. And the window answers all the time, also while a NAT bridge, whose commands take seconds,
starts or stops.

**The network is drawn with the keyboard too.** Each component has a key, written beside it in the
window: `Ctrl+H` adds a machine (a host), `Ctrl+R` a router, `Ctrl+W` a switch, and so on. `Ctrl+C`
makes a cable, and chooses its kind and its ports: between the two components that are selected, or
from the selected one to the next you click. These keys act in the *Topology* view only, and never
while you write: in a text `Ctrl+C` still copies. The project, which `Ctrl+W` closed, is closed with
`Ctrl+Shift+W` now. The cable tool (`Ctrl+K`) also takes two clicks, not only a drag.

**What failed in silence is said.** A project that could not be written (a full disk) was called
"saved", and its file was lost: now the file stays what it was, and the window says why. A
machine that could not start (without Podman, or with a kernel that this computer refuses) stayed
"on" for ever: now it goes off, and the notice says why (for the routers on Arch Linux, a C library
that is not installed by itself). One whose console could not open stopped halfway through its boot:
when the terminal chosen for it is not installed, in the original too, and, with `--headless`, when
its screen was that of an `ssh -X` that has ended. Now the console opens in an xterm, or the machine
goes on without one, and you are told. A switch or a router that was to show its terminal, on a
computer without xterm, went off as soon as it was on: it does without. When a program that the
networks need is not installed, the notice names it. A notice showed its title only: a *Details*
button opens the whole text, and what a project loses when it is opened, because an image is not
installed, is said in a dialog, before you save it.

**IPv6 everywhere.** Between machines, across routers (static routes, RIPng, OSPFv3), out to the
Internet through a NAT bridge, and in Kathará's own IPv6 lab, with both kinds of machines. A Debian
machine of the original's that had only an IPv6 address was cut off, in the original too: now it
works. The drawing shows the IPv6 addresses beside the others. An address written by halves
(`2001:db8:1:10/64`, a `::` forgotten) is told to you, not left for you to find out. And where your
computer has no IPv6, so that a bridge or a container cannot have it, Marionnet says so.

**Nothing goes on running behind your back.** When Marionnet was killed, or you left your desktop
session with it open, pieces of its machines stayed, in the original too, and each could keep a
processor busy until the next restart of the computer. On a busy computer it happened after an
ordinary shutdown of a machine as well. Now all of a machine ends with it.

**Repaired too**

- *Cables.* One can be unplugged while the network runs, and plugged in again, from its menu
  (*Disconnect*, *Reconnect*), as in the original: only a script could do it. A loss written `5%`,
  with the sign, or `0,5`, with a comma, is that loss: both counted for nothing.
- *Hubs and switches.* On a busy computer one could start with two ports that never heard each
  other, in the original too: VDE's switch mistakes one program for another when they plug in
  together. Now they plug in one after the other.
- *Machines.* *Restart Now*, after a change to a running machine's address, restarts it. One that
  does not want to shut down kept you waiting for more than a minute, in silence, also when you
  closed the project: now you are told, and *Power Off* ends it at once. When the kernel of one
  ended by itself, whatever you asked waited three seconds. With the temporary folder on a USB
  stick none started: another is used, and the notice says why. One to which you gave another
  distribution in the window kept its memory, too little perhaps to start: it gets what the new
  image suggests, as in the original.
- *Projects.* None is copied elsewhere while it runs, nor a running machine's disk exported, as in
  the original: the copy would have been half written. Ctrl+C in the terminal, while a project was
  being written for the first time, left nothing of it: what was asked before is now done before
  Marionnet ends.
- *The drawing.* The light of a port, and its name, could end up under a component or under what is
  written there: now they are always in sight. So is the component you choose: beside the right
  border its own properties covered it, and a double click there never opened its terminal. Nothing
  was arranged when a component was called `edge` or `node`; and the drawing exported for Graphviz
  can be rendered again, with the kind of each component written in its place.
- *The newest distributions.* On Debian 13, Ubuntu 26.04 and Arch the clocks of the original's
  Debian machines stood at UTC: they have the time zone of the computer again. On Arch nothing was
  arranged in the drawing, with the Graphviz that it has now (16), and a component with a very long
  name did not start.
- *The window.* It could die, on a busy computer, just after a menu closed under the pointer (a
  fault of GTK before 4.18), and, on the newest distributions, as it ended because a script had
  told it to. On a Wayland desktop without GNOME's settings (Hyprland, Sway) some texts were a
  column one word wide. A key held down did its thing again and again: `Enter` on a running switch
  opened ten terminals, and the key that closes the project asked twenty times whether to save,
  each question on top of the others. Now it does it once. And once the menu of a component had
  closed, `Delete` and the arrows did nothing: the keyboard was no longer on the drawing. With a
  few machines and switches, a component taken away stopped the window for two seconds as soon as
  a table was shown: now it is not noticed. A journal scrolls under what chooses it, with no empty
  pages at its end.
- *What you write.* In the tables an address, a click on the next cell, another address: the second
  was often lost, because the cell you had left took the keyboard back. In the panel a number was
  lost with a click on the drawing, and a text with anything but `Enter`. Now what you write is
  given when you leave the cell, or the field, wherever you go, and it is in the project that you
  save; `Escape` puts back what was there.
- *Images.* Where an old Marionnet was installed, a new machine gets the newest kernel it can run
  on, no longer an old one that does not boot; and the kernels, images and variants you keep in
  `~/.marionnet` are seen. Their folder can have any name: with a space in it (or an `à`) no
  machine started. Nor did one ever again that you had started while its image was still being
  installed, in the original too: now it waits for the whole of it, and you are told. The banner
  about the images that are not installed goes away once they are. An image that was copied
  without its date, which the kernels look at, is told to you with the command that puts it right,
  as in the original. `marionnet images` waited for ever for a site that does not answer: now it
  gives up, and says so.
- Started by root, Marionnet says that it should not be, as the original does.

**An independent test** went through the whole program before this release. What it found, some
fifty defects, most of them in 0.2.0 too, is corrected. Among them: two Marionnets open at once
stopped each other's machines; a full temporary folder, or one with a long path or a space in it,
blocked everything; an image whose download was interrupted was taken for good; a name typed
without `.mar` replaced a project without asking; two cables between the same components were drawn
as one; a renamed cable lost its defects; the lock of an exam could be lifted by who sits it, and
closing the window threw their work away (an exam is now always saved, without asking); a Kathará
lab written on Windows, or with links among its files, did not start as in Kathará.

**The projects of others.** A `.mar` file made on purpose could lead Marionnet to other files of
the computer (by a link in it, or by the name of a document): it is not opened now. Nor does
Marionnet follow the links that a running machine leaves in the folder that it shares. One thing
has not changed, because User-Mode Linux is made so, in the original too: root in one of its
guests can reach your files through that folder. Start a stranger's machines as you would run a
stranger's program; the machines that are containers see that folder only.

**Tested as before, on both processors.** The suite that compares marionnet-rs with the original
Marionnet and with Kathará now also runs on ARM computers, with the package installed: the same
networks, the same verdicts, and 30 labs started in Kathará and in marionnet-rs with no
difference to declare
([COMPATIBILITY.md](https://github.com/Mattex125/marionnet-rust/blob/main/COMPATIBILITY.md)).
It was tried in a whole ARM virtual machine too, but not on a real Mac: if you try it there, an
issue with the outcome, good or bad, helps.

## Install

Ubuntu 24.04+, Debian 13, Linux Mint 22, Arch, Omarchy — in a terminal:

```bash
curl -fsSL https://github.com/Mattex125/marionnet-rust/releases/latest/download/install.sh | bash
```

It installs the package for your processor, offers to download the guest images (about 1 GB; on
ARM 600 MB) and checks the computer. By hand: open `marionnet-rs_amd64.deb` below (Ubuntu,
Debian, Mint; `marionnet-rs_arm64.deb` on an ARM computer), or `makepkg -si` in
`aur-marionnet-rs-bin.tar.gz` (Arch); then `marionnet images fetch`.

Your own images (a course's), the build from the sources and everything else:
https://github.com/Mattex125/marionnet-rust#readme — `SHA256SUMS` lists the files' digests.
