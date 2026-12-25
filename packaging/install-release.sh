#!/bin/bash
# install.sh — install Marionnet (marionnet-rs) from a release, in one command:
#
#   curl -fsSL https://github.com/Mattex125/marionnet-rust/releases/latest/download/install.sh | bash
#
# It installs the package of this distribution (Ubuntu, Debian, Linux Mint: the .deb; Arch,
# Omarchy, EndeavourOS, Manjaro: the marionnet-rs-bin package, built with makepkg) and of this
# processor (x86-64 or ARM), offers to download the guest images, and checks the host with
# `marionnet doctor`. It asks for sudo when it needs it. Options (after `| bash -s --`, or
# `bash install.sh ...`):
#
#   --yes         ask nothing: install, and download the guest images
#   --no-images   do not download the guest images
#   --system      the guest images for every account (/usr/local/share/marionnet; on ARM they
#                 are Podman's, which keeps each account's apart)
#   --from DIR    take the release's files from DIR, not from GitHub (a classroom without
#                 Internet, a test)
#
# marionnet-rs is the `marionnet` command: it takes the place of an original Marionnet's. This
# script says so, and when another `marionnet` would still answer in a terminal (one in
# /usr/local/bin, ~/.local/bin or ~/bin, an alias) it names it and offers to rename it; it
# never deletes anything of the original's.
#
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -euo pipefail

# Everything is in main(), run by the last line with its standard input closed: piped from curl,
# bash then has the whole script before running any of it (a download cut short runs
# nothing), and no command it starts (apt, dpkg, makepkg, sudo) can read the rest of the
# script, or an answer meant for a question, from that input. Questions read /dev/tty.
main() {
REPO=https://github.com/Mattex125/marionnet-rust
# where the releases' files are downloaded from (the CI points it at a local copy, to test
# the same downloads a user's install makes)
RELEASES=${MARIONNET_RELEASES_URL:-$REPO/releases}
# the release this script belongs to (written in by the release workflow)
VERSION=@VERSION@

yes=no images=ask system=no from=""
while (( $# > 0 )); do
  case $1 in
    --yes|-y) yes=yes ;;
    --no-images) images=no ;;
    --system) system=yes ;;
    --from) from=${2:?--from needs a directory}; shift ;;
    -h|--help)
      cat <<'HELP'
install.sh [--yes] [--no-images] [--system] [--from DIR]
  installs Marionnet's package for this distribution, offers to download the guest images,
  and checks the host (marionnet doctor). It asks for sudo when it needs it.
  --yes         ask nothing: install, and download the guest images
  --no-images   do not download the guest images
  --system      the guest images for every account (/usr/local/share/marionnet)
  --from DIR    take the release's files from DIR, not from GitHub
HELP
      exit 0 ;;
    *) echo "install.sh: unknown option $1 (try --help)" >&2; exit 2 ;;
  esac
  shift
done

# colours only on a terminal (not in a log)
if [[ -t 1 ]]; then b=$'\033[1m' n=$'\033[0m'; else b="" n=""; fi
if [[ -t 2 ]]; then y=$'\033[33m' r=$'\033[31m' e=$'\033[0m'; else y="" r="" e=""; fi
say()  { printf '%s==> %s%s\n' "$b" "$*" "$n"; }
warn() { printf '%swarning:%s %s\n' "$y" "$e" "$*" >&2; }
die()  { printf '%serror:%s %s\n' "$r" "$e" "$*" >&2; exit 1; }

# a question, answered on the terminal even when this script comes through a pipe
ask() {
  local q=$1 default=$2 a
  if [[ $yes == yes ]]; then return 0; fi
  if ! { : </dev/tty; } 2>/dev/null; then [[ $default == y ]]; return; fi
  read -r -p "$q [$([[ $default == y ]] && echo Y/n || echo y/N)] " a </dev/tty || a=""
  a=${a:-$default}
  [[ $a == [yY]* ]]
}

[[ $(uname -s) == Linux ]] || die "Marionnet runs on Linux. On a Mac, run this inside a Linux \
virtual machine ($REPO#on-a-mac)."
# the machines: User-Mode Linux kernels on x86, containers elsewhere
cpu=$(uname -m)
case $cpu in
  x86_64) machines=kernels size="about 1 GB" ;;
  aarch64) machines=containers size="about 600 MB" ;;
  *) die "Marionnet is packaged for x86-64 and 64-bit ARM computers; this one is $cpu." ;;
esac

# the distribution, read in a subshell: sourcing /etc/os-release here would replace VERSION
# (this release) with the distribution's own VERSION ("24.04.5 LTS (Noble Numbat)")
[[ -r /etc/os-release ]] || die "cannot read /etc/os-release: which distribution is this?"
# shellcheck disable=SC1091  # the distribution's file, read where it runs
os() { ( . /etc/os-release >/dev/null 2>&1; printf '%s' "${!1:-}" ); }
os_id=$(os ID) os_name=$(os PRETTY_NAME)
os_name=${os_name:-$os_id}
case " $os_id $(os ID_LIKE) " in
  *" debian "*|*" ubuntu "*) family=debian ;;
  *" arch "*) family=arch ;;
  *) die "$os_name is not packaged: build Marionnet from the sources ($REPO#from-the-sources)." ;;
esac

SUDO=""
if [[ $family == arch ]]; then
  # makepkg refuses root; pacman then needs sudo
  (( EUID != 0 )) || die "on Arch, run this as your own user (makepkg refuses root), one that \
can use sudo: it asks for sudo when it needs it"
  command -v sudo >/dev/null || die "sudo is needed: as root, 'pacman -S sudo', add your user to \
the wheel group ('usermod -aG wheel YOU') and allow it ('EDITOR=nano visudo', uncomment the \
%wheel line); then run this again as your user"
  SUDO=sudo
elif (( EUID != 0 )); then
  command -v sudo >/dev/null || die "sudo is needed to install packages: run this as root, or \
install sudo"
  SUDO=sudo
fi
say "Installing Marionnet (marionnet-rs) on $os_name"

# an original Marionnet installed as a package: marionnet-rs takes its place (the two give the
# same commands), so it is removed -- but not without asking
original=()
case $family in
  debian) dpkg-query -W -f='${Status}' marionnet 2>/dev/null | grep -q 'ok installed' \
            && original+=(marionnet) ;;
  arch)   pacman -Qq marionnet 2>/dev/null | grep -qx marionnet && original+=(marionnet) ;;
esac
if (( ${#original[@]} )); then
  warn "the original Marionnet is installed (the package '${original[*]}'). marionnet-rs takes \
its place, because both are the 'marionnet' command: that package is removed. Your projects \
and the guest images stay, and work with this one (its sudoers rule has to be granted again, \
see 'marionnet doctor'). To go back later, see the README (\"If you already have the original \
Marionnet\")."
  ask "Replace the original Marionnet with marionnet-rs?" n \
    || die "nothing installed, the original Marionnet is untouched. Run this again and answer \
yes (or pass --yes) to replace it."
fi

# where the release's files come from
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
chmod 0755 "$work"
fetch() {  # fetch NAME: the release file NAME into $work
  local name=$1
  if [[ -n $from ]]; then
    cp "$from/$name" "$work/$name" || die "$name is not in $from"
    return
  fi
  local url
  if [[ $VERSION == @VERSION@ ]]; then url="$RELEASES/latest/download/$name"
  else url="$RELEASES/download/v$VERSION/$name"; fi
  local with code=0
  if command -v curl >/dev/null; then
    with=curl
    curl -fL --progress-bar --connect-timeout 30 --speed-time 60 -o "$work/$name" "$url" || code=$?
  elif command -v wget >/dev/null; then
    with=wget
    wget -q --show-progress -T 30 -t 10 -O "$work/$name" "$url" || code=$?
  else
    die "neither curl nor wget is installed"
  fi
  # wget, quiet, does not even say that it failed
  (( code == 0 )) || die "$url cannot be downloaded ($with ended with code $code): check the \
connection to the Internet, then run this again"
}

case $family in
  debian)
    # the system's architecture, not the kernel's: a Raspberry Pi can have a 32-bit system
    # on a 64-bit kernel
    arch=$(dpkg --print-architecture)
    case $arch in
      amd64|arm64) ;;
      *) die "this system is a 32-bit one ($arch): Marionnet needs a 64-bit system." ;;
    esac
    # the versioned .deb of a local copy, or the release's version-less one
    deb=marionnet-rs_$arch.deb
    if [[ -n $from && ! -e $from/$deb ]]; then
      # (`|| true`: nothing found is said on the next line, not by bash that ends here)
      deb=$(cd "$from" && ls marionnet-rs_*_"$arch".deb 2>/dev/null | sort -V | tail -1) || true
      [[ -n $deb ]] || die "no marionnet-rs .deb for $arch in $from"
    fi
    say "Downloading the package"
    fetch "$deb"
    $SUDO apt-get update -qq
    # a release too old for its GTK (Ubuntu 22.04, Debian 12, Linux Mint 21): said plainly,
    # before apt fails on "unmet dependencies"
    need=$(dpkg-deb -f "$work/$deb" Depends | grep -o 'libgtk-4-1 (>= [^)]*)' | sed 's/.*>= //; s/)//') || true
    have=$(apt-cache policy libgtk-4-1 2>/dev/null | sed -n 's/^ *Candidate: //p')
    if [[ -n $need ]] && { [[ -z $have || $have == "(none)" ]] \
         || ! dpkg --compare-versions "$have" ge "$need"; }; then
      die "$os_name offers GTK ${have:-(none)}, and Marionnet needs GTK $need or newer: Ubuntu \
24.04, Debian 13, Linux Mint 22 or a newer release (README, \"Requirements\")."
    fi
    say "Installing it (and what it needs) with apt"
    $SUDO env DEBIAN_FRONTEND=noninteractive apt-get install -y -q "$work/$deb"
    ;;
  arch)
    # the 32-bit C library of the routers' kernel, on x86 only
    if [[ $cpu == x86_64 ]] && ! grep -q '^\[multilib\]' /etc/pacman.conf; then
      warn "the [multilib] repository is off: the routers' images need its lib32-glibc"
      if ask "Enable [multilib] in /etc/pacman.conf?" y; then
        if grep -q '^#\[multilib\]' /etc/pacman.conf; then
          $SUDO sed -i '/^#\[multilib\]/,/^#Include/ s/^#//' /etc/pacman.conf
        else  # no section to uncomment (a trimmed pacman.conf, as Docker's Arch image has)
          printf '\n[multilib]\nInclude = /etc/pacman.d/mirrorlist\n' | $SUDO tee -a /etc/pacman.conf >/dev/null
        fi
        grep -q '^\[multilib\]' /etc/pacman.conf || die "could not enable [multilib] in /etc/pacman.conf"
      fi
    fi
    extra=()
    grep -q '^\[multilib\]' /etc/pacman.conf && extra+=(lib32-glibc)
    # Arch supports no partial upgrade: installing packages means updating the system first
    say "Updating the system and installing the build tools${extra:+ and ${extra[*]}}"
    $SUDO pacman -Syu --needed --noconfirm base-devel "${extra[@]}"
    say "Downloading the package's recipe"
    fetch aur-marionnet-rs-bin.tar.gz
    tar -xzf "$work/aur-marionnet-rs-bin.tar.gz" -C "$work"
    if [[ -n $from ]]; then  # the release tarball from the copy too, where makepkg looks first
      cp "$from"/marionnet-rs-*-"$cpu"-linux.tar.gz "$work/marionnet-rs-bin/" 2>/dev/null || true
    fi
    say "Building the package with makepkg"
    (cd "$work/marionnet-rs-bin" && makepkg -s --noconfirm)
    pkg=$(cd "$work/marionnet-rs-bin" && makepkg --packagelist | grep -v -- '-debug-' | head -1)
    [[ -f $pkg ]] || die "makepkg did not build the package"
    # what it conflicts with goes only now that the package is built: the original package,
    # or marionnet-rs built from the sources (pacman --noconfirm would refuse the conflict)
    gone=("${original[@]}")
    pacman -Qq marionnet-rs 2>/dev/null | grep -qx marionnet-rs && gone+=(marionnet-rs)
    if (( ${#gone[@]} )); then
      say "Removing ${gone[*]}"
      # -dd: what needs 'marionnet' (its image packages) is satisfied again by marionnet-rs
      $SUDO pacman -Rdd --noconfirm "${gone[@]}"
    fi
    say "Installing it with pacman"
    $SUDO pacman -U --noconfirm "$pkg"
    ;;
esac
# by its full path until the end: another `marionnet` may come first in the PATH
mrn=/usr/bin/marionnet
[[ -x $mrn ]] || die "the installation did not give a $mrn command"
say "$("$mrn" --version) is installed: it is the 'marionnet' command from now on"

# another `marionnet` that a terminal would still start instead: an original built from its
# sources (/usr/local/bin), a launcher in ~/.local/bin or ~/bin. Renamed (never deleted) if
# the user agrees, so that `marionnet` starts this one; the original stays usable by its new
# name. Not with --yes alone: renaming someone's files is asked for in person.
renamed=no
other=$(type -P marionnet 2>/dev/null || true)
if [[ -n $other && $other != "$mrn" && $(readlink -f "$other") != "$mrn" ]]; then
  moved="$other-original"
  as=""; [[ -w $(dirname "$other") ]] || as=sudo
  warn "another 'marionnet' comes first in your PATH: $other (an original Marionnet?). Typed \
in a terminal, 'marionnet' would start it, not marionnet-rs; the applications menu starts \
marionnet-rs. Renaming it to $moved makes 'marionnet' start marionnet-rs, and keeps the \
original usable under that name."
  if [[ $yes != yes ]] && ask "Rename $other to $moved?" n; then
    $as mv -n "$other" "$moved"
    [[ ! -e $other && ! -L $other ]] || die "could not rename $other"
    say "Renamed $other to $moved"
    renamed=yes
  else
    warn "left as it is. To do it later: ${as:+$as }mv $other $moved"
  fi
fi
# an alias or a shell function named marionnet in the shell's start-up files wins over any
# command: only named, the files are the user's
for f in ~/.bashrc ~/.bash_aliases ~/.profile ~/.bash_profile ~/.zshrc; do
  [[ -r $f ]] || continue
  if hits=$(grep -nE '^[[:space:]]*(alias[[:space:]]+marionnet=|(function[[:space:]]+)?marionnet[[:space:]]*\(\))' "$f"); then
    warn "$f defines 'marionnet' itself (line ${hits%%:*}): in a terminal that definition wins \
over marionnet-rs. Remove it, or use /usr/bin/marionnet."
  fi
done
# the name to give in the messages below: the bare one only if it now starts this one (by
# another path to the same file, maybe: on Arch /usr/sbin is /usr/bin, and comes first)
first=$(type -P marionnet 2>/dev/null || true)
if [[ -n $first && $(readlink -f "$first") == "$mrn" ]]; then cmd=marionnet; else cmd=$mrn; fi

# the guest images
report=$("$mrn" doctor 2>&1 || true)
if grep -Eq "FAIL  (Guest|Container) images" <<<"$report"; then
  if [[ $machines == containers && $EUID == 0 ]]; then
    say "No guest images yet: Podman keeps each user's apart. As the user who will run \
Marionnet: $cmd images fetch"
  elif [[ $images != no ]] && ask "Download the guest images now ($size, once per computer)?" y; then
    if [[ $machines == containers ]]; then
      [[ $system == no ]] || warn "--system: Podman keeps the images of each user apart; these \
are yours"
      say "Downloading the guest images"
      "$mrn" images fetch
    elif [[ $system == yes || $EUID == 0 ]]; then
      say "Downloading the guest images for every account"
      $SUDO "$mrn" images fetch --system
    else
      say "Downloading the guest images into ~/.local/share/marionnet"
      "$mrn" images fetch
    fi
  else
    say "No guest images yet: '$cmd images fetch' downloads them, or install your own \
(README, \"Guest images\")"
  fi
fi

say "Checking this computer"
"$mrn" doctor || true
echo
say "Done. Start Marionnet from the applications menu, or with: $cmd"
if [[ $renamed == yes ]]; then
  say "A terminal opened before this may still remember the old 'marionnet': open a new one \
(or run 'hash -r' in it)."
fi
}

main "$@" </dev/null
