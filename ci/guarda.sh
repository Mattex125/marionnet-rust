#!/bin/bash
# (branch for trials) the drawing's test on Arch, with what Graphviz is asked and answers
pacman -Syu --noconfirm --needed gtk4 libadwaita gtksourceview5 graphviz vde2 xorg-server-xvfb xorg-xauth cantarell-fonts ttf-dejavu > /tmp/p.log 2>&1 || tail -20 /tmp/p.log
say() { local t=$1; sed 's/%/%25/g; s/\r/%0D/g' | awk -v t="$t" '{ x = x $0 "%0A" } END { printf "::notice title=%s::%s\n", t, substr(x, 1, 3900) }'; }
{ pacman -Q gtk4 libadwaita graphviz xorg-server-xvfb vde2 pango cairo; /usr/bin/dot -V 2>&1; } | say versions
sed -n '1,95p' /usr/bin/xvfb-run | grep -v '^#' | say "xvfb-run 1"
sed -n '96,200p' /usr/bin/xvfb-run | say "xvfb-run 2"
mkdir /spy /played
cat > /usr/local/bin/dot <<'E'
#!/bin/bash
f=/spy/$(date +%s%N)
cat > $f.in
t=$(date +%s%N); /usr/bin/dot "$@" < $f.in > $f.out 2> $f.err; rc=$?
echo "dot $* : exit $rc, $(( ($(date +%s%N)-t)/1000000 )) ms" > $f.how
cat $f.out; exit $rc
E
chmod +x /usr/local/bin/dot
export GDK_BACKEND=x11 GSK_RENDERER=cairo NO_AT_BRIDGE=1 GTK_A11Y=none MRN_IMAGES=/share
install -m 0755 /tests/canvas /played/canvas
cd crates/marionnet-gui
for i in 1 2; do
  rm -f /spy/*
  xvfb-run -n $((100 + i)) -s "-screen 0 1280x1024x24" timeout 300 /played/canvas > /played/log 2>&1
  { echo "exit $?"; tail -n 5 /played/log; } | say "canvas, alone, $i"
  n=0
  for how in /spy/*.how; do
    f=${how%.how} n=$((n + 1))
    [ $n -le 6 ] || break
    { cat $how; echo "-- stderr"; head -c 700 $f.err; echo "-- answer"; head -c 1300 $f.out; echo "-- question"; head -c 1500 $f.in; } | say "round $i, dot $n"
  done
done
