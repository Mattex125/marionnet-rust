# title: OSPFv3, area 0 (under "router ospf6")
# for: quagga_ospf6
 router-id 0.0.0.1
 interface eth0 area 0.0.0.0
 redistribute connected
