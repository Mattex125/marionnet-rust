# title: IPv6 address of an interface
# for: machine router
ip -6 addr add 2001:db8:1::1/64 dev eth0
ip link set eth0 up
