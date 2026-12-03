"""Final unprivileged namespace assertion immediately before native APT exec."""
import os
from pathlib import Path
import re
import socket
import sys

CAPS = ("CapInh", "CapPrm", "CapEff", "CapBnd", "CapAmb")
MARKER = b"NOBLE_APT_ISOLATED\n"


def verify(uid, gid, parent_net, current_net, status, interfaces, ipv4_routes, ipv6_routes):
    if (uid <= 0 or gid <= 0 or not re.fullmatch(r"net:\[[0-9]+\]", parent_net)
            or not re.fullmatch(r"net:\[[0-9]+\]", current_net) or current_net == parent_net):
        raise ValueError("apt-network-boundary")
    if (interfaces != {"lo"} or len(ipv4_routes.splitlines()) != 1
            or any(line.split()[-1:] != ["lo"] for line in ipv6_routes.splitlines())):
        raise ValueError("apt-network-routes")
    fields = dict((key, value.split()) for key, _, value in
                  (line.partition(":") for line in status.splitlines()))
    if (fields["Uid"] != [str(uid)] * 4 or fields["Gid"] != [str(gid)] * 4
            or fields["Groups"] or fields["NoNewPrivs"] != ["1"]
            or any(fields[key] != ["0000000000000000"] for key in CAPS)):
        raise ValueError("apt-privilege-boundary")


def main(args):
    uid, gid, parent_net, *apt_args = args
    verify(int(uid), int(gid), parent_net, os.readlink("/proc/self/ns/net"),
           Path("/proc/self/status").read_text(), {name for _, name in socket.if_nameindex()},
           Path("/proc/net/route").read_text(), Path("/proc/net/ipv6_route").read_text())
    if not (apt_args == ["update"] or apt_args == ["--simulate", "check"] or
            (apt_args[:4] == ["--simulate", "--no-remove", "--no-download", "install"]
             and apt_args[4:] and all(re.fullmatch(r"[a-z0-9][a-z0-9+.-]*", p) for p in apt_args[4:]))):
        raise ValueError("apt-arguments")
    if set(os.environ) != {"PATH", "LC_ALL", "HOME", "APT_CONFIG"}:
        raise ValueError("apt-environment")
    os.write(1, MARKER)
    os.execve("/usr/bin/apt-get", ["/usr/bin/apt-get", *apt_args], os.environ)


if __name__ == "__main__":
    main(sys.argv[1:])
