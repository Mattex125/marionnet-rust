#!/bin/bash
# install.sh — install Marionnet (marionnet-rs) from a release, in one command:
#
#   curl -fsSL https://github.com/Mattex125/marionnet-rust/releases/latest/download/install.sh | bash
#
# It installs the package of this distribution (Ubuntu, Debian, Linux Mint: the .deb; Arch,
# Omarchy, EndeavourOS, Manjaro: the marionnet-rs-bin package, built with makepkg), offers to
# download the guest images, and checks the host with `marionnet doctor`. It asks for sudo
# when it needs it. Options (after `| bash -s --`, or `bash install.sh ...`):
#
#   --yes         ask nothing: install, and download the guest images
#   --no-images   do not download the guest images
#   --system      the guest images for every account (/usr/local/share/marionnet)
#   --from DIR    take the release's files from DIR, not from GitHub (a classroom without
#                 Internet, a test)
#
# Copyright (C) 2026  marionnet-rs contributors
# SPDX-License-Identifier: GPL-2.0-or-later
set -euo pipefail

REPO=https://github.com/Mattex125/marionnet-rust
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

say()  { printf '\033[1m==> %s\033[0m\n' "$*"; }
warn() { printf '\033[33mwarning:\033[0m %s\n' "$*" >&2; }
die()  { printf '\033[31merror:\033[0m %s\n' "$*" >&2; exit 1; }

# a question, answered on the terminal even when this script comes through a pipe
ask() {
  local q=$1 default=$2 a
  if [[ $yes == yes ]]; then return 0; fi
  if ! { : </dev/tty; } 2>/dev/null; then [[ $default == y ]]; return; fi
  read -r -p "$q [$([[ $default == y ]] && echo Y/n || echo y/N)] " a </dev/tty || a=""
  a=${a:-$default}
  [[ $a == [yY]* ]]
}

[[ $(uname -m) == x86_64 ]] || die "Marionnet's virtual machines are x86 Linux kernels: this \
$(uname -m) computer cannot run them (ARM laptops and Apple Silicon Macs are not supported)."

SUDO=""
if (( EUID != 0 )); then
  command -v sudo >/dev/null || die "sudo is needed to install packages; run this as root, or install sudo"
  SUDO=sudo
fi

# the distribution
. /etc/os-release 2>/dev/null || die "cannot read /etc/os-release: which distribution is this?"
ids=" ${ID:-} ${ID_LIKE:-} "
case $ids in
  *" debian "*|*" ubuntu "*) family=debian ;;
  *" arch "*) family=arch ;;
  *) die "${PRETTY_NAME:-this distribution} is not packaged: build Marionnet from the sources \
($REPO#from-the-sources)." ;;
esac
say "Installing Marionnet on ${PRETTY_NAME:-$ID}"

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
and the guest images stay, and work with this one; you can go back by removing marionnet-rs \
and installing the original again."
  ask "Replace the original Marionnet with marionnet-rs?" n \
    || die "nothing installed, the original Marionnet is untouched. Run this again and answer \
yes (or pass --yes) to replace it."
fi
# an original Marionnet built from its sources, in /usr/local: it stays, side by side
if [[ -e /usr/local/bin/marionnet.native ]]; then
  warn "an original Marionnet is also installed in /usr/local, and it stays. Its 'marionnet' \
comes first in the PATH: typed in a terminal, 'marionnet' starts the original; the \
applications menu (and /usr/bin/marionnet) start marionnet-rs. Its guest images are shared."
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
  if [[ $VERSION == @VERSION@ ]]; then url="$REPO/releases/latest/download/$name"
  else url="$REPO/releases/download/v$VERSION/$name"; fi
  if command -v curl >/dev/null; then curl -fL --progress-bar -o "$work/$name" "$url"
  elif command -v wget >/dev/null; then wget -q --show-progress -O "$work/$name" "$url"
  else die "neither curl nor wget is installed"; fi
}

case $family in
  debian)
    # the versioned .deb of a local copy, or the release's version-less one
    deb=marionnet-rs_amd64.deb
    if [[ -n $from && ! -e $from/$deb ]]; then
      deb=$(cd "$from" && ls marionnet-rs_*_amd64.deb 2>/dev/null | sort -V | tail -1)
      [[ -n $deb ]] || die "no marionnet-rs .deb in $from"
    fi
    say "Downloading the package"
    fetch "$deb"
    say "Installing it (and what it needs) with apt"
    $SUDO apt-get update -qq
    $SUDO env DEBIAN_FRONTEND=noninteractive apt-get install -y -q "$work/$deb"
    ;;
  arch)
    (( EUID != 0 )) || die "on Arch, run this as your own user (makepkg refuses root); it asks \
for sudo when it needs it"
    if ! grep -q '^\[multilib\]' /etc/pacman.conf; then
      warn "the [multilib] repository is off: the routers' images need its lib32-glibc"
      if ask "Enable [multilib] in /etc/pacman.conf?" y; then
        $SUDO sed -i '/^#\[multilib\]/,/^#Include/ s/^#//' /etc/pacman.conf
      fi
    fi
    extra=()
    grep -q '^\[multilib\]' /etc/pacman.conf && extra+=(lib32-glibc)
    say "Installing the build tools${extra:+ and ${extra[*]}}"
    $SUDO pacman -Syu --needed --noconfirm base-devel "${extra[@]}"
    say "Downloading the package's recipe"
    fetch aur-marionnet-rs-bin.tar.gz
    tar -xzf "$work/aur-marionnet-rs-bin.tar.gz" -C "$work"
    if [[ -n $from ]]; then  # the release tarball from the copy too, where makepkg looks first
      cp "$from"/marionnet-rs-*-x86_64-linux.tar.gz "$work/marionnet-rs-bin/" 2>/dev/null || true
    fi
    if (( ${#original[@]} )); then
      say "Removing the original Marionnet package"
      # -dd: what needs 'marionnet' (its image packages) is satisfied again by marionnet-rs
      $SUDO pacman -Rdd --noconfirm "${original[@]}"
    fi
    say "Building and installing it with makepkg"
    (cd "$work/marionnet-rs-bin" && makepkg -si --noconfirm)
    ;;
esac
# by its full path: an original Marionnet in /usr/local would answer to the bare name
mrn=/usr/bin/marionnet
[[ -x $mrn ]] || die "the installation did not give a $mrn command"
say "$("$mrn" --version) is installed"

# the guest images
report=$("$mrn" doctor 2>&1 || true)
if grep -q "FAIL  Guest images" <<<"$report"; then
  if [[ $images != no ]] && ask "Download the guest images now (about 1 GB, once per computer)?" y; then
    if [[ $system == yes || $EUID == 0 ]]; then
      say "Downloading the guest images for every account"
      $SUDO "$mrn" images fetch --system
    else
      say "Downloading the guest images into ~/.local/share/marionnet"
      "$mrn" images fetch
    fi
  else
    say "No guest images yet: 'marionnet images fetch' downloads them, or install your own \
(README, \"Guest images\")"
  fi
fi

say "Checking this computer"
"$mrn" doctor || true
echo
if [[ $(command -v marionnet) == "$mrn" ]]; then
  say "Done. Start Marionnet from the applications menu, or with: marionnet"
else
  say "Done. Start Marionnet from the applications menu, or with: $mrn"
fi
